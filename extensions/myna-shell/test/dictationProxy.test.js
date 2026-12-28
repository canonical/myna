// dictationProxy.test.js — the shared daemon proxy's readiness contract.
//
// The bug this guards: the proxy is built asynchronously, so an extension
// enabled *after* startup (unlocking the screen re-enables them all) reaches
// its consumers in the same main-loop iteration that started it, with
// `proxy` still null. The host used to dereference it there and die with
// "can't access property connectObject, this._proxy.proxy is null",
// leaving the daemon on the notification fallback for the rest of the
// session. Consumers must attach through whenReady() instead.
//
//     gjs -m test/dictationProxy.test.js     (from extensions/myna-shell/)

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import System from 'system';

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

// --- Nothing is live in the iteration that starts it ---------------------

{
    const proxy = new DictationProxy();
    proxy.start();
    check('the proxy is not live in the iteration that started it',
        proxy.proxy === null);
    check('an unresolved proxy reads as "daemon absent"', !proxy.present);

    let fired = false;
    proxy.whenReady(() => {
        fired = true;
    });
    check('whenReady defers while creation is in flight', !fired);

    // A teardown inside that window drops the waiter rather than running it
    // against a proxy that is being thrown away.
    proxy.stop();
    let ran = false;
    const loop = GLib.MainLoop.new(null, false);
    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 500, () => {
        ran = true;
        loop.quit();
        return GLib.SOURCE_REMOVE;
    });
    loop.run();
    check('the mainloop ran (the waiter had its chance)', ran);
    check('stop() drops a pending waiter', !fired);
}

// --- It does resolve, and a waiter attached before then still fires ------

if (GLib.getenv('DBUS_SESSION_BUS_ADDRESS')) {
    const proxy = new DictationProxy();
    proxy.start();

    let fired = false;
    proxy.whenReady(() => {
        fired = true;
    });

    const loop = GLib.MainLoop.new(null, false);
    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 2000, () => {
        loop.quit();
        return GLib.SOURCE_REMOVE;
    });
    proxy.whenReady(() => loop.quit());
    loop.run();

    check('a waiter fires once creation resolves', fired);
    check('the proxy is live once resolved', proxy.proxy !== null);

    // Late waiters run immediately — the host's enable() after a
    // re-enable must not wait for a second resolution.
    let immediate = false;
    proxy.whenReady(() => {
        immediate = true;
    });
    check('whenReady on a live proxy fires synchronously', immediate);

    // The bus watch says at once when the daemon goes and comes back.
    {
        const watched = new DictationProxy();
        const seen = [];
        watched.watchPresence(present => seen.push(present));
        const pump = ms => {
            const spin = GLib.MainLoop.new(null, false);
            GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
                spin.quit();
                return GLib.SOURCE_REMOVE;
            });
            spin.run();
        };
        const name = 'com.canonical.Myna.Dictation';
        const own = () => Gio.bus_own_name(Gio.BusType.SESSION, name,
            Gio.BusNameOwnerFlags.NONE, null, null, null);
        pump(300);
        check('no daemon reads as absent', watched.present === false && seen.join() === 'false');
        let id = own();
        pump(300);
        check('a daemon that takes the name reads as present', watched.present === true);
        Gio.bus_unown_name(id);
        id = own();
        pump(300);
        check('a restart is seen as gone, then back',
            watched.present === true && seen.join() === 'false,true,false,true');
        Gio.bus_unown_name(id);
    }

    // No stop() here: it calls disconnectObject(), which GNOME Shell adds to
    // GObject and plain gjs does not have. Teardown of a *resolved* proxy is
    // Shell-only ground, covered on hardware.
} else {
    print('skip resolution tests (no session bus)');
}

print(failures === 0 ? 'PASS dictationProxy.test.js' : `FAIL dictationProxy.test.js: ${failures} failure(s)`);
System.exit(failures === 0 ? 0 : 1);
