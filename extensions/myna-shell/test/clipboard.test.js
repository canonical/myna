// clipboard.test.js - the clipboard owner against a stand-in daemon.
//
// A fake daemon on a private bus publishes request ids the way the real one
// does (PropertiesChanged) and serves the text once to the first taker, so
// what is asserted is what the daemon would see.
//
//     gjs -m test/clipboard.test.js     (from extensions/myna-shell/)

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import System from 'system';

import {ClipboardOwner} from '../clipboard.js';
import {DictationProxy} from '../dictationProxy.js';

let failures = 0;
function check(name, cond) {
    if (cond)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

const NAME = 'com.canonical.Myna.Dictation';
const PATH = '/com/canonical/Myna/Dictation';
const XML = `<node><interface name='${NAME}'>
  <method name='TakeClipboard'>
    <arg type='s' direction='in'/><arg type='s' direction='out'/></method>
  <method name='ClipboardOwned'>
    <arg type='s' direction='in'/><arg type='b' direction='in'/></method>
  <property name='State' type='s' access='read'/>
  <property name='ClipboardRequest' type='s' access='read'/>
</interface></node>`;

if (!GLib.getenv('DBUS_SESSION_BUS_ADDRESS')) {
    print('skip no session bus (run under dbus-run-session)');
    System.exit(0);
}

const texts = {a: 'Hello\n.dot line è', b: 'Second.'};
const taken = [];
const answers = [];
let request = '';
const bus = Gio.DBusConnection.new_for_address_sync(
    Gio.dbus_address_get_for_bus_sync(Gio.BusType.SESSION, null),
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT |
    Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, null, null);
const info = Gio.DBusNodeInfo.new_for_xml(XML).lookup_interface(NAME);
bus.register_object(PATH, info, (conn, sender, path, iface, method, params, invocation) => {
    if (method === 'TakeClipboard') {
        const [id] = params.deepUnpack();
        taken.push(id);
        const text = texts[id];
        delete texts[id];
        if (text === undefined) {
            invocation.return_dbus_error('org.freedesktop.DBus.Error.InvalidArgs', 'no request');
            return;
        }
        invocation.return_value(new GLib.Variant('(s)', [text]));
    } else {
        answers.push(params.deepUnpack());
        invocation.return_value(null);
    }
}, (conn, sender, path, iface, prop) =>
    new GLib.Variant('s', prop === 'ClipboardRequest' ? request : 'idle'), null);

function publish(id) {
    request = id;
    bus.emit_signal(null, PATH, 'org.freedesktop.DBus.Properties', 'PropertiesChanged',
        new GLib.Variant('(sa{sv}as)',
            [NAME, {ClipboardRequest: new GLib.Variant('s', id)}, []]));
}

const loop = new GLib.MainLoop(null, false);
const pause = ms => new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
    resolve();
    return GLib.SOURCE_REMOVE;
}));
function until(what, done) {
    return new Promise(resolve => {
        const deadline = GLib.get_monotonic_time() + 5e6;
        GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
            if (done()) {
                resolve();
                return GLib.SOURCE_REMOVE;
            }
            if (GLib.get_monotonic_time() > deadline) {
                check(`timed out waiting for ${what}`, false);
                resolve();
                return GLib.SOURCE_REMOVE;
            }
            return GLib.SOURCE_CONTINUE;
        });
    });
}

(async () => {
  try {
    bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
        'org.freedesktop.DBus', 'RequestName',
        new GLib.Variant('(su)', [NAME, 0]), null, Gio.DBusCallFlags.NONE, -1, null);

    const proxy = new DictationProxy();
    proxy.start();
    await until('the proxy', () => proxy.proxy !== null);
    const set = [];
    let failNext = false;
    const owner = new ClipboardOwner({
        proxy,
        setText: text => {
            if (failNext)
                throw new Error('no clipboard');
            set.push(text);
        },
        log: m => print(`# ${m}`),
    });
    owner.enable();

    publish('a');
    await until('the answer', () => answers.length >= 1);
    check('the text is fetched by id and set intact', set[0] === 'Hello\n.dot line è');
    check('the daemon is told it worked', answers[0][0] === 'a' && answers[0][1] === true);

    failNext = true;
    publish('b');
    await until('the failure answer', () => answers.length >= 2);
    check('a failed set is reported, not claimed', answers[1][0] === 'b' && answers[1][1] === false);

    failNext = false;
    publish('gone');
    await until('the lost race', () => taken.includes('gone'));
    await new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, 150, () => {
        resolve();
        return GLib.SOURCE_REMOVE;
    }));
    check('a request already taken sets and answers nothing', set.length === 1 && answers.length === 2);

    owner.disable();
    texts.c = 'After.';
    publish('c');
    await new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, 150, () => {
        resolve();
        return GLib.SOURCE_REMOVE;
    }));
    check('a disabled owner takes nothing', !taken.includes('c'));

    // Enabled again (the extension off and on, or a screen unlock), the owner
    // takes each request once, not once per enable.
    owner.enable();
    texts.d = 'Again.';
    publish('d');
    await until('the answer after enabling again', () => answers.some(a => a[0] === 'd'));
    await pause(150);
    check('re-enabled, it sets the text', set.at(-1) === 'Again.');
    check('re-enabled, it takes the request once', taken.filter(id => id === 'd').length === 1);
    owner.disable();

    // Off and on again before the proxy exists: two waiters, one watch.
    const young = new DictationProxy();
    young.start();
    const quick = [];
    const flighty = new ClipboardOwner({proxy: young, setText: t => quick.push(t)});
    flighty.enable();
    flighty.disable();
    flighty.enable();
    await until('the young proxy', () => young.proxy !== null);
    texts.e = 'Once.';
    publish('e');
    await until('the answer to the flighty owner', () => answers.some(a => a[0] === 'e'));
    await pause(150);
    check('off and on before the proxy is ready takes the request once',
        taken.filter(id => id === 'e').length === 1);
    flighty.disable();

    // The daemon goes and comes back (a snap refresh): the same proxy hears
    // the new daemon's requests.
    owner.enable();
    bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
        'org.freedesktop.DBus', 'ReleaseName', new GLib.Variant('(s)', [NAME]), null,
        Gio.DBusCallFlags.NONE, -1, null);
    await until('the name to be gone', () => !proxy.present);
    request = '';
    bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
        'org.freedesktop.DBus', 'RequestName', new GLib.Variant('(su)', [NAME, 0]), null,
        Gio.DBusCallFlags.NONE, -1, null);
    await until('the name to be back', () => proxy.present);
    texts.f = 'After a restart.';
    publish('f');
    await until('the answer after a restart', () => answers.some(a => a[0] === 'f'));
    check('a restarted daemon is heard', set.at(-1) === 'After a restart.');
    owner.disable();

    loop.quit();
    System.exit(failures === 0 ? 0 : 1);
  } catch (e) {
    print(`FAIL ${e}\n${e.stack}`);
    System.exit(1);
  }
})();
loop.run();
