// daemonPackaging.js — ask the daemon how it is packaged.
//
// Read from the daemon itself, never from the proxy's property cache: the
// proxy reloads the cache after a name owner change, so right after one it can
// still hold the previous daemon's answer, or none. A daemon released before
// the `Packaging` property has no such property: the caller gets null, which
// resolve.js reads as the released snap.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {parsePackaging} from './resolve.js';

const PROPERTY = 'Packaging';
const TIMEOUT_MS = 2000;

/**
 * @param {Gio.DBusProxy} proxy - the daemon's proxy.
 * @param {function({kind: string, hud: string[]}|null): void} callback -
 *     called once, with the parsed answer or null.
 */
export function readPackaging(proxy, callback) {
    proxy.get_connection().call(
        proxy.get_name(), proxy.get_object_path(),
        'org.freedesktop.DBus.Properties', 'Get',
        new GLib.Variant('(ss)', [proxy.get_interface_name(), PROPERTY]),
        null, Gio.DBusCallFlags.NO_AUTO_START, TIMEOUT_MS, null,
        (connection, res) => {
            let text = null;
            try {
                text = connection.call_finish(res).recursiveUnpack()[0];
            } catch (_e) {
                // No such property: an older daemon.
            }
            callback(parsePackaging(text));
        });
}
