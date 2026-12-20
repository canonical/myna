// daemonPackaging.test.js - the packaging read against a stand-in daemon on a
// private bus: one that publishes `Packaging`, one released before it, and
// one that publishes nonsense.
//
//     gjs -m test/daemonPackaging.test.js     (from extensions/myna-shell/)

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import System from 'system';

import {readPackaging} from '../daemonPackaging.js';
import {DictationProxy} from '../dictationProxy.js';
import {resolveHudLaunch} from '../resolve.js';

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

if (!GLib.getenv('DBUS_SESSION_BUS_ADDRESS')) {
    print('skip no session bus (run under dbus-run-session)');
    System.exit(0);
}

let packaging = null; // null: the daemon has no such property
const bus = Gio.DBusConnection.new_for_address_sync(
    Gio.dbus_address_get_for_bus_sync(Gio.BusType.SESSION, null),
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT |
    Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, null, null);

// A property the interface does not declare is an error to Get, as on a
// daemon released before it. The nodes are registered once with both
// properties; the getter refuses the one the stand-in "does not have".
const info = Gio.DBusNodeInfo.new_for_xml(`<node><interface name='${NAME}'>
  <property name='State' type='s' access='read'/>
  <property name='Packaging' type='s' access='read'/>
</interface></node>`).lookup_interface(NAME);
bus.register_object(PATH, info, () => {}, (conn, sender, path, iface, prop) => {
    if (prop === 'Packaging' && packaging !== null)
        return new GLib.Variant('s', packaging);
    if (prop === 'State')
        return new GLib.Variant('s', 'idle');
    return null;
}, null);

const loop = new GLib.MainLoop(null, false);

function ask(proxy) {
    return new Promise(resolve => readPackaging(proxy, resolve));
}

(async () => {
    try {
        bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
            'org.freedesktop.DBus', 'RequestName',
            new GLib.Variant('(su)', [NAME, 0]), null, Gio.DBusCallFlags.NONE, -1, null);
        const dictation = new DictationProxy();
        dictation.start();
        await new Promise(resolve => {
            GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
                if (dictation.proxy === null)
                    return GLib.SOURCE_CONTINUE;
                resolve();
                return GLib.SOURCE_REMOVE;
            });
        });

        packaging = '{"kind":"native"}';
        const native = await ask(dictation.proxy);
        check('a native daemon says native', native?.kind === 'native');
        check('...so the renderer is myna-hud on the path, never snap',
            JSON.stringify(resolveHudLaunch({
                getenv: () => null,
                isExecutable: p => p === 'myna-hud' || p === 'snap',
                packaging: native,
            }).argv) === '["myna-hud"]');

        packaging = '{"kind":"snap","hud":["snap","run","myna.hud"]}';
        const snap = await ask(dictation.proxy);
        check('a snap daemon says its launcher',
            JSON.stringify(snap?.hud) === '["snap","run","myna.hud"]');

        packaging = null;
        check('a daemon released before the property gives null',
            (await ask(dictation.proxy)) === null);

        packaging = 'not json';
        check('nonsense gives null', (await ask(dictation.proxy)) === null);

    } catch (e) {
        check(`threw ${e}`, false);
    } finally {
        loop.quit();
    }
})();

loop.run();
print(failures === 0 ? 'PASS daemonPackaging.test.js' :
    `FAIL daemonPackaging.test.js: ${failures} failure(s)`);
System.exit(failures === 0 ? 0 : 1);
