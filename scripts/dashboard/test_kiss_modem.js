#!/usr/bin/env node
// KISS modems on the dashboard: the Interfaces modal lists them, Add KISS modem checks its
// fields as the backend does and sends add_kiss_modem or update_kiss_modem, and a live row of
// one sorts with the radios in the network view and peer details. Runs the shipped modals.js,
// health.js, network_view.js and peer_details.js code against stubs.

'use strict';

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var repoRoot = path.join(__dirname, '..', '..');
function read(relative) {
    return fs.readFileSync(path.join(repoRoot, relative), 'utf8');
}

var modals = read('dashboard/static/js/modals.js');
var health = read('dashboard/static/js/health.js');
var networkView = read('dashboard/static/js/network_view.js');
var peerDetails = read('dashboard/static/js/peer_details.js');
var index = read('dashboard/index.html');

function sourceRange(source, startMarker, endMarker) {
    var start = source.indexOf(startMarker);
    var end = source.indexOf(endMarker, start);
    assert(start !== -1 && end !== -1, startMarker + ' range must exist');
    return source.slice(start, end);
}

function functionSource(source, name) {
    var start = source.indexOf('function ' + name + '(');
    assert.notStrictEqual(start, -1, name + ' must exist');
    var depth = 0;
    for (var index = source.indexOf('{', start); index < source.length; index++) {
        if (source[index] === '{') depth++;
        if (source[index] === '}') {
            depth--;
            if (depth === 0) return source.slice(start, index + 1);
        }
    }
    throw new Error('unterminated function ' + name);
}

function lineSource(source, start) {
    var at = source.indexOf(start);
    assert.notStrictEqual(at, -1, start + ' must exist');
    return source.slice(at, source.indexOf('\n', at) + 1);
}

// Objects made inside the vm compare as plain data.
function plain(value) {
    return JSON.parse(JSON.stringify(value));
}

function harness(opts) {
    opts = opts || {};
    var h = { fields: {}, errors: {}, invoked: [], notices: [], dialogs: [], rows: [], containers: {}, refreshes: 0 };
    var context = {
        console: console,
        Promise: Promise,
        window: {},
        document: {
            getElementById: function(id) { return h.fields[id] || h.containers[id] || null; },
            querySelectorAll: function() { return []; }
        },
        RS: {
            kit: {
                dialog: function(options) {
                    var dlg = {
                        options: options,
                        open: true,
                        isOpen: function() { return dlg.open; },
                        close: function() { dlg.open = false; options.onClose(); },
                        dialog: { addEventListener: function() {} }
                    };
                    h.dialogs.push(dlg);
                    return dlg;
                }
            },
            ui: {
                createInterfaceRow: function(iface, ifaceType) {
                    h.rows.push([iface.name, ifaceType, context.getIfaceDetailText(iface, ifaceType)]);
                    return {};
                }
            },
            invoke: function(name, args) {
                h.invoked.push({ name: name, args: args });
                return opts.reject ? Promise.reject({ message: opts.reject }) : Promise.resolve({ queued: true });
            }
        },
        showToast: function() {},
        _netdlgTextField: function(id, label, o) {
            h.fields[id] = { value: o && o.value != null ? String(o.value) : '' };
            return '[' + label + ']';
        },
        _netdlgSwitch: function(id, label, desc, on) {
            h.fields[id] = { checked: !!on };
            return '[' + label + ']';
        },
        _netdlgNoticeSlot: function() { return ''; },
        _netdlgFoot: function(primary) { return '[' + primary + ']'; },
        _netdlgValue: function(id) { return h.fields[id] ? String(h.fields[id].value || '').trim() : ''; },
        _netdlgFieldError: function(id, message) { h.errors[id] = message; return false; },
        _netdlgClearErrors: function() { h.errors = {}; },
        _netdlgSetError: function() {},
        _netdlgPrimary: function() { return {}; },
        _netdlgBusy: function() {},
        _netdlgNotice: function(dlg, message) { if (message) h.notices.push(message); },
        _developerModeEnabled: function() { return false; },
        refreshConfigInterfaces: function() { h.refreshes++; }
    };
    vm.createContext(context);
    vm.runInContext([
        functionSource(modals, '_ifaceString'),
        functionSource(modals, '_ifaceIfacNetworkName'),
        functionSource(modals, '_ifaceIfacPassphrase'),
        functionSource(modals, '_ifaceHasIfac'),
        functionSource(modals, '_ifacFieldsHtml'),
        functionSource(modals, '_ifacSyncFields'),
        functionSource(modals, '_ifacReadValues'),
        functionSource(modals, '_ifacApplyArgs'),
        functionSource(modals, '_ifacGuardEmpty'),
        functionSource(modals, '_netdlgPort'),
        functionSource(modals, '_normaliseHostEditContext'),
        functionSource(modals, '_statsNameMatchesConfig'),
        functionSource(modals, 'getIfaceDetailText'),
        functionSource(modals, 'kissModemSummary'),
        functionSource(modals, 'renderModalInterfaceSection'),
        functionSource(modals, 'removeHubInterface'),
        functionSource(modals, 'openInterfaceEditModal'),
        sourceRange(modals, '// ------------------------------------------------------------------ KISS modem',
            '// ------------------------------------------------------------------ Host setup'),
        // health.js: the saved-interface cache and how a row sorts.
        'var _cachedConfigByName = null;',
        functionSource(health, 'isJoinedInterfaceName'),
        functionSource(health, 'interfaceSectionForConfigType'),
        functionSource(health, 'getConfiguredInterfaceRecord'),
        functionSource(health, 'isTcpInterfaceType'),
        functionSource(health, 'isLoraInterfaceType'),
        functionSource(health, 'isEditableInterfaceType'),
        functionSource(health, '_interfaceConfigByName'),
        functionSource(health, 'isConfiguredKissModem'),
        functionSource(health, 'classifyInterface'),
        // peer_details.js: the kind a person's connection is.
        'var lastStats = null;',
        lineSource(peerDetails, 'var PERSON_CONNECTION_KINDS = '),
        functionSource(peerDetails, 'personConnectionKind'),
        // network_view.js: a row's subtitle.
        functionSource(networkView, 'sub')
    ].join('\n'), context, { filename: 'kiss-modem-dashboard.js' });
    h.context = context;
    h.container = function(id) {
        h.containers[id] = { innerHTML: '', appendChild: function() {} };
        return h.containers[id];
    };
    return h;
}

function settle() {
    return new Promise(function(resolve) { setImmediate(resolve); });
}

var cases = [];
function test(name, fn) { cases.push([name, fn]); }

test('the Interfaces modal lists KISS modems and removes one with its own command', function() {
    var h = harness();
    var list = h.container('modal-kiss-modem-list');
    h.context.renderModalInterfaceSection('modal-kiss-modem-list', [], 'kiss_modem');
    assert.ok(list.innerHTML.indexOf('No KISS modems configured.') !== -1, list.innerHTML);

    h.context.renderModalInterfaceSection('modal-kiss-modem-list', [
        { name: 'modem73', target_host: '127.0.0.1', target_port: '8001', bitrate: '1200' },
        { name: 'Hand written', target_host: '127.0.0.1', target_port: '8002' }
    ], 'kiss_modem');
    assert.deepStrictEqual(plain(h.rows), [
        ['modem73', 'kiss_modem', '127.0.0.1:8001 | 1200 bps'],
        ['Hand written', 'kiss_modem', '127.0.0.1:8002']
    ]);

    h.context.removeHubInterface('kiss_modem', 'modem73');
    assert.deepStrictEqual(plain(h.invoked), [{ name: 'remove_kiss_modem', args: { name: 'modem73' } }]);

    assert.ok(index.indexOf('<div id="modal-kiss-modem-list">') !== -1);
    assert.ok(modals.indexOf("renderModalInterfaceSection('modal-kiss-modem-list', ifaces.kiss_modem || [], 'kiss_modem');") !== -1);
});

test('Add KISS modem opens with the defaults', function() {
    var h = harness();
    h.context.openKissModemModal();
    assert.strictEqual(h.dialogs[0].options.title, 'Add KISS modem');
    assert.strictEqual(h.fields['kiss-host'].value, '127.0.0.1');
    assert.strictEqual(h.fields['kiss-port'].value, '8001');
    assert.strictEqual(h.fields['kiss-bitrate'].value, '1200');
    assert.strictEqual(h.fields['kiss-name'].value, '');
    assert.strictEqual(h.fields['kiss-ifac'].checked, false);
    assert.deepStrictEqual(plain(h.context.KISS_MODEM_DEFAULTS), { host: '127.0.0.1', port: 8001, bitrate: 1200 });
});

test('a bad field stops the dialog before anything is sent', function() {
    [
        ['kiss-host', '', 'Enter the modem’s address, like 127.0.0.1.'],
        ['kiss-host', 'has space', 'Enter the modem’s address, like 127.0.0.1.'],
        ['kiss-host', 'a/b', 'Enter the modem’s address, like 127.0.0.1.'],
        ['kiss-port', '0', 'Use a port from 1 to 65535.'],
        ['kiss-port', '70000', 'Use a port from 1 to 65535.'],
        ['kiss-bitrate', '4', 'Use a bitrate from 5 to 62499 bps.'],
        ['kiss-bitrate', '62500', 'Use a bitrate from 5 to 62499 bps.'],
        ['kiss-bitrate', '', 'Use a bitrate from 5 to 62499 bps.']
    ].forEach(function(bad) {
        var h = harness();
        h.context.openKissModemModal();
        h.fields[bad[0]].value = bad[1];
        h.context.submitKissModem();
        assert.strictEqual(h.errors[bad[0]], bad[2], bad.join(' '));
        assert.strictEqual(h.invoked.length, 0, bad.join(' '));
    });
    // The network name and passphrase switch on with neither filled is a mistake.
    var h = harness();
    h.context.openKissModemModal();
    h.fields['kiss-ifac'].checked = true;
    h.context.submitKissModem();
    assert.strictEqual(h.errors['kiss-ifac-network-name'], 'Add a network name or passphrase.');
    assert.strictEqual(h.invoked.length, 0);
});

test('Add sends add_kiss_modem with the fields and IFAC, then closes', function() {
    var h = harness();
    h.context.openKissModemModal();
    h.fields['kiss-name'].value = 'modem73';
    h.fields['kiss-ifac'].checked = true;
    h.fields['kiss-ifac-network-name'].value = 'hf';
    h.fields['kiss-ifac-passphrase'].value = 'secret';
    h.context.submitKissModem();
    assert.deepStrictEqual(plain(h.invoked), [{
        name: 'add_kiss_modem',
        args: { args: {
            name: 'modem73', host: '127.0.0.1', port: 8001, bitrate: 1200,
            ifac_enabled: true, ifac_network_name: 'hf', ifac_passphrase: 'secret'
        } }
    }]);
    return settle().then(function() {
        assert.strictEqual(h.dialogs[0].open, false);
        assert.strictEqual(h.refreshes, 1);
    });
});

test('Edit opens from the saved entry and sends update_kiss_modem with old_name', function() {
    var h = harness();
    h.context.openInterfaceEditModal('kiss_modem', 'modem73', {
        name: 'modem73', target_host: 'radio.local', target_port: '8100', bitrate: '300',
        network_name: 'hf', passphrase: 'secret'
    });
    assert.strictEqual(h.dialogs[0].options.title, 'Edit KISS modem');
    assert.strictEqual(h.fields['kiss-host'].value, 'radio.local');
    assert.strictEqual(h.fields['kiss-port'].value, '8100');
    assert.strictEqual(h.fields['kiss-bitrate'].value, '300');
    assert.strictEqual(h.fields['kiss-name'].value, 'modem73');
    assert.strictEqual(h.fields['kiss-ifac'].checked, true);
    h.fields['kiss-bitrate'].value = '600';
    h.context.submitKissModem();
    assert.deepStrictEqual(plain(h.invoked), [{
        name: 'update_kiss_modem',
        args: { args: {
            name: 'modem73', host: 'radio.local', port: 8100, bitrate: 600,
            ifac_enabled: true, ifac_network_name: 'hf', ifac_passphrase: 'secret', old_name: 'modem73'
        } }
    }]);
    // A section written by hand without a bitrate opens at the default.
    var hand = harness();
    hand.context.openInterfaceEditModal('kiss_modem', 'Hand', { name: 'Hand', target_host: '127.0.0.1', target_port: '8001' });
    assert.strictEqual(hand.fields['kiss-bitrate'].value, '1200');
});

test('a refusal from the backend stays in the open dialog', function() {
    var h = harness({ reject: 'Another interface already has this name' });
    h.context.openKissModemModal();
    h.context.submitKissModem();
    return settle().then(function() {
        assert.strictEqual(h.dialogs[0].open, true);
        assert.deepStrictEqual(h.notices, ['Another interface already has this name']);
        // The dialog takes a second try once the first has settled.
        h.context.submitKissModem();
        assert.strictEqual(h.invoked.length, 2);
    });
});

test('a configured KISS modem sorts with the radios, and a plain TCP client does not', function() {
    var h = harness();
    var c = h.context;
    c._cachedConfigByName = c._interfaceConfigByName({
        kiss_modem: [{ name: 'modem73', target_host: '127.0.0.1', target_port: '8001', bitrate: '1200' }],
        tcp_client: [{ name: 'Hub', target_host: 'hub.example', target_port: '4242' }]
    });
    assert.strictEqual(c.interfaceSectionForConfigType('kiss_modem'), 'lora');
    assert.strictEqual(c.isEditableInterfaceType('kiss_modem'), true);
    assert.strictEqual(c.classifyInterface({ name: 'modem73', type: 'TCPClientInterface', role: 'normal' }), 'lora');
    assert.strictEqual(c.classifyInterface({ name: 'TCPInterface[modem73/127.0.0.1:8001]', type: 'TCPClientInterface' }), 'lora');
    assert.strictEqual(c.classifyInterface({ name: 'Hub', type: 'TCPClientInterface', role: 'normal' }), 'tcp');

    // Peer details: the live row decides; a paused modem (no live row) falls back to its saved entry.
    c.lastStats = { interface_stats: { interfaces: [
        { name: 'modem73', type: 'TCPClientInterface', role: 'normal' },
        { name: 'Hub', type: 'TCPClientInterface', role: 'normal' }
    ] } };
    assert.strictEqual(c.personConnectionKind('modem73'), 'Radio');
    assert.strictEqual(c.personConnectionKind('Hub'), 'Internet');
    c.lastStats = null;
    assert.strictEqual(c.personConnectionKind('modem73'), 'Radio');
});

test('the network view says where the modem is and offers Add KISS modem on the Radio card', function() {
    var h = harness();
    assert.strictEqual(h.context.sub({
        kind: 'lora', ifaceType: 'kiss_modem',
        iface: { target_host: '127.0.0.1', target_port: '8001', bitrate: '1200' }
    }), '127.0.0.1:8001 · 1200 bps');
    assert.ok(networkView.indexOf("link('Add KISS modem', 'add-kiss')") !== -1);
    assert.ok(networkView.indexOf("case 'add-kiss': if (typeof openKissModemModal === 'function') openKissModemModal(); return;") !== -1);
    assert.ok(networkView.indexOf("if (c.ifaceType === 'kiss_modem' && i.bitrate) f.push(['Bitrate', esc(i.bitrate + ' bps')]);") !== -1);
});

cases.reduce(function(chain, entry) {
    return chain.then(function() {
        return Promise.resolve(entry[1]()).then(function() {
            console.log('ok - ' + entry[0]);
        });
    });
}, Promise.resolve()).catch(function(error) {
    console.error(error);
    process.exitCode = 1;
});
