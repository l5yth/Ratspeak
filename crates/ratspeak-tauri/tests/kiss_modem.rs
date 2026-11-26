//! KISS modems through the IPC surface and its invoke gate: added, edited,
//! paused, resumed and removed, against fake KISS TNCs on loopback and a
//! standalone in-process Reticulum (KM3, KM4, KM6, KM8).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ratspeak_tauri::{config::DashboardConfig, db, state::AppState};
use rns_identity::identity::Identity;
use rns_transport::messages::{TransportQuery, TransportQueryResponse};
use serde_json::{Value, json};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};

/// Keeps every operation status the commands broadcast.
#[derive(Default)]
struct Statuses(Mutex<Vec<Value>>);

impl ratspeak_core::Emitter for Statuses {
    fn try_emit(&self, event: &str, payload: Value) -> Result<(), ratspeak_core::EmitError> {
        if event == "node_operation_status" {
            self.0.lock().unwrap().push(payload);
        }
        Ok(())
    }
}

/// A fake KISS TNC on loopback that holds every connection it accepts open.
struct FakeTnc {
    port: u16,
    accepted: Arc<AtomicUsize>,
}

impl FakeTnc {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                held.push(stream);
            }
        });
        Self { port, accepted }
    }

    fn connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Fixture {
    state: Arc<AppState>,
    statuses: Arc<Statuses>,
    config_dir: PathBuf,
    window: tauri::WebviewWindow<MockRuntime>,
    _app: tauri::App<MockRuntime>,
    _root: tempfile::TempDir,
}

impl Fixture {
    /// An app with an active identity, `reticulum` and `interfaces` as its
    /// config's sections, and a standalone network when `running` is set.
    fn new(reticulum: &str, interfaces: &str, running: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let data_root = root.path().to_path_buf();
        ratspeak_runtime::lxmf::initialize_storage_namespace(&data_root).unwrap();
        let config_dir = data_root.join("rns");
        let config = DashboardConfig {
            data_root: data_root.clone(),
            data_dir: data_root.join(".ratspeak"),
            rns_config_dir: config_dir.clone(),
            rns_config_dir_overridden: true,
            max_log_entries: 20,
        };
        let pool = db::init_pool(&data_root).unwrap();
        db::init_schema(&pool).unwrap();
        let statuses = Arc::new(Statuses::default());
        let state = Arc::new(AppState::new(
            config,
            pool,
            statuses.clone(),
            Arc::new(ratspeak_core::NoopNotifier),
        ));
        assert!(ratspeak_runtime::rns_config::write_config(
            &config_dir,
            &format!("[reticulum]\nshare_instance = No\n{reticulum}\n[interfaces]\n{interfaces}"),
        ));
        // Interface commands are the active identity's data (KEY9).
        let key = Identity::new().get_private_key().unwrap().to_vec();
        let (hash, _) = ratspeak_runtime::lxmf::LxmfManager::import_identity_to_data_dir(
            &state.config.data_dir,
            &key,
            "Radio",
            &state.db,
        )
        .unwrap();
        db::set_active_identity(&state.db, &hash).unwrap();
        if running {
            let network = tauri::async_runtime::block_on(
                ratspeak_runtime::rns::RnsManager::init_with_policy(
                    config_dir.to_str().unwrap(),
                    None,
                    Arc::new(AtomicBool::new(true)),
                    rns_runtime::shared_instance::InstancePolicy::Standalone,
                ),
            )
            .unwrap();
            state.set_rns(network);
        }
        let app = mock_builder()
            .manage(Arc::clone(&state))
            .invoke_handler(ratspeak_tauri::invoke_gate::gated(
                tauri::generate_handler![
                    ratspeak_tauri::commands::interfaces::add_kiss_modem,
                    ratspeak_tauri::commands::interfaces::update_kiss_modem,
                    ratspeak_tauri::commands::interfaces::remove_kiss_modem,
                    ratspeak_tauri::commands::interfaces::pause_interface,
                    ratspeak_tauri::commands::interfaces::resume_interface,
                    ratspeak_tauri::commands::interfaces::add_tcp_connection,
                    ratspeak_tauri::commands::interfaces::api_connection_history,
                ],
            ))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self {
            state,
            statuses,
            config_dir,
            window,
            _app: app,
            _root: root,
        }
    }

    fn call(&self, command: &str, args: Value) -> Result<Value, Value> {
        get_ipc_response(
            &self.window,
            tauri::webview::InvokeRequest {
                cmd: command.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: if cfg!(any(windows, target_os = "android")) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: tauri::ipc::InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|response| response.deserialize().unwrap())
    }

    fn refused(&self, command: &str, args: Value) -> String {
        let error = self.call(command, args).unwrap_err();
        error["message"].as_str().unwrap().to_owned()
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.config_dir.join("config")).unwrap()
    }

    fn group(&self, group: &str) -> Vec<Value> {
        ratspeak_runtime::rns_config::get_all_interfaces(&self.config_dir)[group]
            .as_array()
            .unwrap()
            .clone()
    }

    fn kiss_modem(&self, name: &str) -> Option<Value> {
        self.group("kiss_modem")
            .into_iter()
            .find(|entry| entry["name"] == name)
    }

    /// Whether transport runs an interface called `name`.
    fn running(&self, name: &str) -> bool {
        let handle = self
            .state
            .rns
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .handle
            .clone();
        let name = name.to_owned();
        tauri::async_runtime::block_on(async move {
            matches!(
                handle.query_transport(TransportQuery::GetInterfaceStats).await,
                Some(TransportQueryResponse::InterfaceStats(stats))
                    if stats.iter().any(|stat| stat.name == name)
            )
        })
    }

    /// Whether a status of `operation` at `step` was broadcast.
    fn reported(&self, operation: &str, step: &str) -> Option<Value> {
        self.statuses
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|status| status["operation"] == operation && status["step"] == step)
            .cloned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let network = self.state.rns.write().unwrap().take();
        if let Some(network) = network {
            tauri::async_runtime::block_on(network.handle.shutdown_and_wait());
        }
    }
}

#[test]
fn kiss_modems_are_added_edited_paused_resumed_and_removed_through_the_gate() {
    let fixture = Fixture::new("", "", true);
    let first = FakeTnc::start();

    let added = fixture
        .call(
            "add_kiss_modem",
            json!({ "args": { "host": "127.0.0.1", "port": first.port, "bitrate": 1200 } }),
        )
        .unwrap();
    let name = format!("KISS modem 127.0.0.1:{}", first.port);
    assert_eq!(added["iface_name"], name);
    let entry = fixture.kiss_modem(&name).unwrap();
    assert_eq!(entry["kiss_framing"], "yes");
    assert_eq!(entry["bitrate"], "1200");
    wait_until("the first TNC's link", || {
        first.connections() == 1 && fixture.running(&name)
    });
    wait_until("the add's status", || {
        fixture
            .reported("add_kiss_modem", "KISS modem connecting")
            .is_some()
    });

    // An edit restarts it on its new modem, under its new name and bitrate.
    let second = FakeTnc::start();
    let edited = fixture
        .call(
            "update_kiss_modem",
            json!({ "args": {
                "old_name": name, "name": "HF modem", "host": "127.0.0.1",
                "port": second.port, "bitrate": 300,
            } }),
        )
        .unwrap();
    assert_eq!(edited["iface_name"], "HF modem");
    assert!(fixture.kiss_modem(&name).is_none());
    assert_eq!(fixture.kiss_modem("HF modem").unwrap()["bitrate"], "300");
    wait_until("the second TNC's link", || {
        second.connections() == 1 && fixture.running("HF modem") && !fixture.running(&name)
    });

    fixture
        .call(
            "pause_interface",
            json!({ "args": { "name": "HF modem", "iface_type": "kiss_modem" } }),
        )
        .unwrap();
    wait_until("the pause", || !fixture.running("HF modem"));
    assert_eq!(fixture.kiss_modem("HF modem").unwrap()["enabled"], false);

    fixture
        .call(
            "resume_interface",
            json!({ "args": { "name": "HF modem", "iface_type": "kiss_modem" } }),
        )
        .unwrap();
    wait_until("the resume's new link", || {
        second.connections() == 2 && fixture.running("HF modem")
    });
    assert_eq!(fixture.kiss_modem("HF modem").unwrap()["enabled"], true);

    fixture
        .call("remove_kiss_modem", json!({ "name": "HF modem" }))
        .unwrap();
    assert!(fixture.group("kiss_modem").is_empty());
    wait_until("the removal", || {
        !fixture.running("HF modem")
            && fixture
                .reported("remove_kiss_modem", "KISS modem removed.")
                .is_some()
    });
}

#[test]
fn kiss_modem_commands_refuse_bad_fields_before_writing() {
    let fixture = Fixture::new(
        "",
        "  [[Keep]]\n    type = TCPClientInterface\n    target_host = keep.example\n    target_port = 4242\n  [[Hand KISS]]\n    type = TCPClientInterface\n    kiss_framing = yes\n    target_host = 127.0.0.1\n",
        false,
    );
    let base = fixture.config();
    let add = |args: Value| fixture.refused("add_kiss_modem", json!({ "args": args }));

    for (host, port, bitrate, message) in [
        (
            "has space",
            8001,
            1200,
            "Enter the modem's address, like 127.0.0.1.",
        ),
        (
            "#host",
            8001,
            1200,
            "Enter the modem's address, like 127.0.0.1.",
        ),
        ("127.0.0.1", 0, 1200, "Use a port from 1 to 65535."),
        ("127.0.0.1", 70_000, 1200, "Use a port from 1 to 65535."),
        ("127.0.0.1", 8001, 4, "Use a bitrate from 5 to 62499 bps."),
        (
            "127.0.0.1",
            8001,
            62_500,
            "Use a bitrate from 5 to 62499 bps.",
        ),
        ("127.0.0.1", 8001, -1, "Use a bitrate from 5 to 62499 bps."),
    ] {
        assert_eq!(
            add(json!({ "host": host, "port": port, "bitrate": bitrate })),
            message
        );
    }
    assert_eq!(
        add(json!({ "name": "[x]", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 })),
        "Use a name without [, ], = or #."
    );
    assert_eq!(
        add(json!({ "name": "Keep", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 })),
        "Another interface already has this name"
    );
    assert_eq!(
        add(json!({
            "host": "127.0.0.1", "port": 8001, "bitrate": 1200,
            "ifac_enabled": true, "ifac_passphrase": "a#b",
        })),
        "Check the network name and passphrase."
    );
    // Only a KISS modem is edited or removed as one.
    assert_eq!(
        fixture.refused(
            "update_kiss_modem",
            json!({ "args": { "old_name": "Keep", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 } }),
        ),
        "Interface not found"
    );
    assert_eq!(
        fixture.refused(
            "update_kiss_modem",
            json!({ "args": { "old_name": "Hand KISS", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 } }),
        ),
        "Invalid KISS modem config"
    );
    assert_eq!(
        fixture.refused("remove_kiss_modem", json!({ "name": "Keep" })),
        "Interface not found"
    );
    // A request the commands cannot read is refused whole.
    assert!(
        fixture
            .call("add_kiss_modem", json!({ "args": { "host": 7 } }))
            .is_err()
    );
    assert!(
        fixture
            .call(
                "update_kiss_modem",
                json!({ "args": { "host": "127.0.0.1" } })
            )
            .is_err()
    );
    assert!(fixture.call("remove_kiss_modem", json!({})).is_err());
    assert_eq!(fixture.config(), base);

    // A failed write changes nothing it can be blamed for.
    fixture
        .call(
            "add_kiss_modem",
            json!({ "args": { "name": "Modem", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 } }),
        )
        .unwrap();
    let with_modem = fixture.config();
    assert_eq!(
        fixture.refused(
            "update_kiss_modem",
            json!({ "args": { "old_name": "Modem", "name": "Keep", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 } }),
        ),
        "Another interface already has this name"
    );
    assert_eq!(fixture.config(), with_modem);
    let backup = fixture.config_dir.join("config.backup");
    std::fs::remove_file(&backup).unwrap();
    std::fs::create_dir(&backup).unwrap();
    assert_eq!(
        fixture.refused("remove_kiss_modem", json!({ "name": "Modem" })),
        "Config write error"
    );
    assert_eq!(fixture.config(), with_modem);
    std::fs::write(
        fixture.config_dir.join("config"),
        "[interfaces]\n  [[Broken\n",
    )
    .unwrap();
    assert_eq!(
        add(json!({ "host": "127.0.0.1", "port": 8001, "bitrate": 1200 })),
        "Config write error"
    );
}

#[test]
fn a_kiss_modem_edit_that_cannot_start_restores_the_previous_section() {
    // Without interface management Reticulum attaches nothing after startup.
    let fixture = Fixture::new("enable_interface_management = No\n", "", true);
    // Ports this test binds itself, so no real modem is ever dialled.
    let (first, second) = (FakeTnc::start(), FakeTnc::start());
    fixture
        .call(
            "add_kiss_modem",
            json!({ "args": { "name": "Modem", "host": "127.0.0.1", "port": first.port, "bitrate": 1200 } }),
        )
        .unwrap();
    wait_until("the failed start", || {
        fixture
            .reported("add_kiss_modem", "Config saved, start failed")
            .is_some()
    });
    let failed = fixture
        .reported("add_kiss_modem", "Config saved, start failed")
        .unwrap();
    assert_eq!(failed["error"], "Reticulum did not start the KISS modem");
    let before_edit = fixture.config();
    assert!(before_edit.contains(&format!("    target_port = {}\n", first.port)));

    fixture
        .call(
            "update_kiss_modem",
            json!({ "args": { "old_name": "Modem", "name": "Modem", "host": "127.0.0.1", "port": second.port, "bitrate": 1200 } }),
        )
        .unwrap();
    wait_until("the rollback", || {
        fixture
            .reported("update_kiss_modem", "Update failed")
            .is_some()
    });
    assert_eq!(fixture.config(), before_edit);
    let rollback = fixture
        .reported("update_kiss_modem", "Update failed")
        .unwrap();
    assert!(
        rollback["error"]
            .as_str()
            .unwrap()
            .contains("Config restored, but old interface restart failed"),
        "{rollback}"
    );
    assert_eq!(first.connections() + second.connections(), 0);
}

#[test]
fn a_kiss_modem_request_from_a_former_identity_session_starts_nothing() {
    let fixture = Fixture::new("", "", true);
    let tnc = FakeTnc::start();
    // The interface lock is fair: the commands' start and stop wait behind this hold.
    let lock = Arc::clone(&fixture.state.auto_interface_lock);
    let held = tauri::async_runtime::block_on(Arc::clone(&lock).lock_owned());
    fixture
        .call(
            "add_kiss_modem",
            json!({ "args": { "name": "Modem", "host": "127.0.0.1", "port": tnc.port, "bitrate": 1200 } }),
        )
        .unwrap();
    fixture
        .call("remove_kiss_modem", json!({ "name": "Modem" }))
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));

    // The identity moves on before either runs: both requests are stale.
    fixture.state.bump_activity_boundary_generation();
    drop(held);
    drop(tauri::async_runtime::block_on(lock.lock_owned()));

    assert_eq!(tnc.connections(), 0);
    assert!(!fixture.running("Modem"));
    assert!(fixture.statuses.0.lock().unwrap().is_empty());
}

#[test]
fn a_kiss_modem_stays_out_of_connection_history_and_tcp_clients() {
    let fixture = Fixture::new("", "", false);
    fixture
        .call(
            "add_kiss_modem",
            json!({ "args": { "name": "Modem", "host": "127.0.0.1", "port": 8001, "bitrate": 1200 } }),
        )
        .unwrap();
    assert_eq!(
        fixture.call("api_connection_history", json!({})).unwrap(),
        json!([])
    );
    assert!(fixture.group("tcp_client").is_empty());
    assert_eq!(fixture.group("kiss_modem").len(), 1);

    // A server connection does enter both, so the checks above can fail.
    fixture
        .call(
            "add_tcp_connection",
            json!({ "args": { "name": "Hub", "host": "hub.example", "port": 4242 } }),
        )
        .unwrap();
    assert_eq!(
        fixture
            .call("api_connection_history", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(fixture.group("tcp_client").len(), 1);
    assert_eq!(fixture.group("kiss_modem").len(), 1);
}
