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
/** How long one wait for a notice lasts. */
export const NOTICE_WAIT_SECONDS = 30;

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
 * Send one request to snapd and read its whole answer.
 * @param {string} socketPath
 * @param {string} text - the HTTP request.
 * @param {function(string|null): void} done - null when snapd cannot be asked.
 * @param {Gio.Cancellable} [cancellable]
 */
function exchange(socketPath, text, done, cancellable = null) {
    const client = new Gio.SocketClient();
    client.connect_async(new Gio.UnixSocketAddress({path: socketPath}), cancellable, (_c, res) => {
        let connection;
        try {
            connection = client.connect_finish(res);
        } catch {
            done(null);
            return;
        }
        const chunks = [];
        const finish = () => {
            try {
                connection.close(null);
            } catch {
                // already gone
            }
            done(new TextDecoder().decode(GLib.Bytes.new(chunks.flat()).toArray()));
        };
        const input = connection.get_input_stream();
        const read = () => input.read_bytes_async(65536, GLib.PRIORITY_DEFAULT, cancellable, (s, r) => {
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
            new TextEncoder().encode(text), GLib.PRIORITY_DEFAULT, cancellable,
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

/**
 * Ask snapd once.
 * @param {string} socketPath
 * @param {string} name - the snap.
 * @param {function(boolean): void} done - false when snapd cannot be asked.
 */
export function queryHeld(socketPath, name, done) {
    exchange(socketPath, request(name), text => done(text === null ? false : refreshHeld(text)));
}

/** How long to rest after the `failures`th failed wait in a row: 5 s, doubling, up to `cap`. */
export function restSeconds(failures, cap) {
    return Math.min(5 * 2 ** Math.min(failures, 10), cap);
}

/** The request that waits up to `seconds` for a refresh-inhibit notice
 * after the time `after` (a notice's own), when there is one. */
export function noticeRequest(after, seconds) {
    const since = after ? `&after=${after}` : '';
    return `GET /v2/notices?types=refresh-inhibit${since}&timeout=${seconds}s HTTP/1.0\r\nHost: localhost\r\n\r\n`;
}

/**
 * The time of the newest notice in snapd's answer to `GET /v2/notices`:
 * a string, null when there is none, undefined when it did not answer as
 * snapd does.
 * @param {string} response - the whole HTTP response.
 */
export function newestNotice(response) {
    const at = response.indexOf('\r\n\r\n');
    if (at < 0)
        return undefined;
    try {
        const notices = JSON.parse(response.slice(at + 4))?.result;
        if (!Array.isArray(notices))
            return undefined;
        const times = notices.map(n => n?.['last-repeated']).filter(t => typeof t === 'string');
        return times.length ? times.sort().at(-1) : null;
    } catch {
        return undefined;
    }
}

/**
 * Wait for snapd to record that it holds a refresh back for some snap. The
 * notice names no snap, so it only says the snap should be asked.
 * @param {string} socketPath
 * @param {string|null} after
 * @param {number} seconds - how long to wait.
 * @param {function(string|null|undefined): void} done - newestNotice's answer.
 * @param {Gio.Cancellable} [cancellable]
 */
export function waitNotice(socketPath, after, seconds, done, cancellable = null) {
    exchange(socketPath, noticeRequest(after, seconds),
        text => done(text === null ? undefined : newestNotice(text)), cancellable);
}

/** Asks at start, at every notice and every POLL_SECONDS, and says when the answer changes. */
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
        this._restId = 0;
        this._cancellable = null;
        this._after = null;
        this._failures = 0;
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
        this._cancellable = new Gio.Cancellable();
        this._follow();
    }

    /** Ask the moment snapd records an inhibition, not at the next poll. A
     * wait that fails (snapd restarting, absent, or one without notices) is
     * repeated after a rest that grows from 5 s to the poll, so a restart
     * costs seconds and a missing snapd hardly anything. */
    _follow() {
        const began = GLib.get_monotonic_time();
        waitNotice(this._socketPath, this._after, NOTICE_WAIT_SECONDS, at => {
            if (this._stopped)
                return;
            if (typeof at === 'string') {
                this._after = at;
                this._ask();
            }
            const failed = at === undefined || (at === null && GLib.get_monotonic_time() - began < 1000000);
            const rest = failed ? restSeconds(this._failures, this._seconds) : 0;
            this._failures = failed ? this._failures + 1 : 0;
            if (!rest) {
                this._follow();
                return;
            }
            this._restId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, rest, () => {
                this._restId = 0;
                this._follow();
                return GLib.SOURCE_REMOVE;
            });
        }, this._cancellable);
    }

    stop() {
        this._stopped = true;
        if (this._timeoutId) {
            GLib.source_remove(this._timeoutId);
            this._timeoutId = 0;
        }
        if (this._restId) {
            GLib.source_remove(this._restId);
            this._restId = 0;
        }
        this._cancellable?.cancel();
        this._cancellable = null;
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
