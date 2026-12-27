// snapdWatch.js - whether snapd is holding a refresh of the myna snap back
// because an app of it is running (#38).
//
// snapd records that on the snap: GET /v2/snaps/myna carries
// `refresh-inhibit` (with the time it will insist) while an auto-refresh
// waits for the snap's apps to quit, and carries nothing otherwise. The
// snapd socket answers reads to anyone, so the Shell reads it, which the
// confined daemon could not without a store-approved interface
// (snap-refresh-observe is for snapd-desktop-integration).
//
// Only Gio, so a test can run it against a socket of its own.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

export const SNAPD_SOCKET = '/run/snapd.socket';
export const SNAP_NAME = 'myna';
/** How often the Shell asks while the HUD is a snap's. */
export const POLL_SECONDS = 300;
export const SOCKET_ENV = 'MYNA_SNAPD_SOCKET';
export const POLL_ENV = 'MYNA_SNAPD_POLL_S';

/** POLL_SECONDS, or the environment's whole seconds for a test. */
export function pollSeconds(getenv = GLib.getenv) {
    const seconds = Number.parseInt(getenv(POLL_ENV) ?? '', 10);
    return seconds > 0 ? seconds : POLL_SECONDS;
}

export function request(name) {
    return `GET /v2/snaps/${name} HTTP/1.0\r\nHost: localhost\r\n\r\n`;
}

/**
 * Whether snapd's answer says a refresh is held back for running apps.
 * Anything it cannot read is no.
 * @param {string} response - the whole HTTP response.
 * @returns {boolean}
 */
export function refreshHeld(response) {
    const at = response.indexOf('\r\n\r\n');
    if (at < 0)
        return false;
    try {
        const body = JSON.parse(response.slice(at + 4));
        return body?.result?.['refresh-inhibit'] != null;
    } catch {
        return false;
    }
}

/**
 * Ask snapd once.
 * @param {string} socketPath
 * @param {string} name - the snap.
 * @param {function(boolean): void} done - false when snapd cannot be asked.
 */
export function queryHeld(socketPath, name, done) {
    const client = new Gio.SocketClient();
    client.connect_async(new Gio.UnixSocketAddress({path: socketPath}), null, (_c, res) => {
        let connection;
        try {
            connection = client.connect_finish(res);
        } catch {
            done(false);
            return;
        }
        const chunks = [];
        const finish = () => {
            try {
                connection.close(null);
            } catch {
                // already gone
            }
            done(refreshHeld(new TextDecoder().decode(GLib.Bytes.new(chunks.flat()).toArray())));
        };
        const input = connection.get_input_stream();
        const read = () => input.read_bytes_async(65536, GLib.PRIORITY_DEFAULT, null, (s, r) => {
            let bytes;
            try {
                bytes = s.read_bytes_finish(r);
            } catch {
                finish();
                return;
            }
            if (bytes.get_size() === 0) {
                finish();
                return;
            }
            chunks.push(Array.from(bytes.toArray()));
            read();
        });
        connection.get_output_stream().write_all_async(
            new TextEncoder().encode(request(name)), GLib.PRIORITY_DEFAULT, null,
            (s, r) => {
                try {
                    s.write_all_finish(r);
                } catch {
                    finish();
                    return;
                }
                read();
            });
    });
}

/** Asks at start and every POLL_SECONDS, and says when the answer changes. */
export class SnapdWatch {
    /**
     * @param {object} deps
     * @param {string} deps.socketPath
     * @param {function(boolean): void} deps.onChange
     * @param {string} [deps.name]
     * @param {number} [deps.seconds]
     * @param {function(boolean): void} [deps.onAnswer] - every answer, changed or not.
     */
    constructor({socketPath, onChange, onAnswer = null, name = SNAP_NAME, seconds = POLL_SECONDS}) {
        this._onAnswer = onAnswer;
        this._socketPath = socketPath;
        this._onChange = onChange;
        this._name = name;
        this._seconds = seconds;
        this._held = false;
        this._timeoutId = 0;
        this._stopped = true;
    }

    get held() {
        return this._held;
    }

    start() {
        if (!this._stopped)
            return;
        this._stopped = false;
        this._ask();
        this._timeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, this._seconds, () => {
            this._ask();
            return GLib.SOURCE_CONTINUE;
        });
    }

    stop() {
        this._stopped = true;
        if (this._timeoutId) {
            GLib.source_remove(this._timeoutId);
            this._timeoutId = 0;
        }
    }

    /** Ask now, out of turn. */
    askNow() {
        if (!this._stopped)
            this._ask();
    }

    _ask() {
        queryHeld(this._socketPath, this._name, held => {
            if (this._stopped)
                return;
            if (held !== this._held) {
                this._held = held;
                this._onChange(held);
            }
            this._onAnswer?.(held);
        });
    }
}
