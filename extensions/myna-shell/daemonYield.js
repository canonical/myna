// daemonYield.js - the daemon stepping aside for a held refresh (#38).
//
// snapd waits for every cgroup of the snap to end before it tries a held
// refresh again, services included, so once the renderer has quit the daemon
// is the last thing in the way. While nothing is going on the Shell stops it,
// the refresh lands and snapd starts it on the new revision. The same rules
// as hud_host/daemon_yield.rs: never leave a person without a daemon, so it
// is started again when the hold is let go without a refresh, and when the
// refresh does not come.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

/** The daemon's user unit. */
export const UNIT = 'snap.myna.myna.service';
/** After the hold is gone, how long snapd has to start the daemon itself. */
export const GRACE_MS = 20_000;
/** How long a held refresh may take once the daemon stepped aside. */
export const STUCK_MS = 120_000;
/** How long the daemon is left alone after a refresh did not come. */
export const COOL_MS = 30 * 60_000;
/** How often snapd is asked while the daemon is stepped aside. */
export const FAST_POLL_SECONDS = 5;

/** `MYNA_CGROUP_ROOT` names another tree to look in, for a test. */
export const CGROUP_ENV = 'MYNA_CGROUP_ROOT';

/** The user manager's cgroup, where `snap run` puts an app's scope. */
export function cgroupRoot(getenv = GLib.getenv) {
    const root = getenv(CGROUP_ENV);
    if (root)
        return root;
    const uid = /^\/run\/user\/(\d+)/.exec(getenv('XDG_RUNTIME_DIR') ?? '')?.[1];
    return uid ? `/sys/fs/cgroup/user.slice/user-${uid}.slice/user@${uid}.service` : null;
}

/**
 * Whether any app or service of the snap other than the daemon has processes
 * under `root`: a `myna` command in a terminal, a Settings helper. Stopping
 * the daemon would not let the refresh through while one runs.
 * @param {string} root
 * @param {number} [depth]
 * @returns {boolean}
 */
export function othersAlive(root, depth = 4) {
    let children;
    try {
        children = Gio.File.new_for_path(root).enumerate_children(
            'standard::name,standard::type', Gio.FileQueryInfoFlags.NONE, null);
    } catch {
        return false;
    }
    try {
        for (let info = children.next_file(null); info; info = children.next_file(null)) {
            if (info.get_file_type() !== Gio.FileType.DIRECTORY)
                continue;
            const name = info.get_name();
            const path = GLib.build_filenamev([root, name]);
            if (name.startsWith('snap.myna.') && name !== UNIT) {
                try {
                    const [, bytes] = GLib.file_get_contents(GLib.build_filenamev([path, 'cgroup.procs']));
                    if (new TextDecoder().decode(bytes).trim() !== '')
                        return true;
                } catch {
                    // gone while looking
                }
            }
            if (depth > 0 && othersAlive(path, depth - 1))
                return true;
        }
    } catch {
        return false;
    }
    return false;
}

export class DaemonYield {
    constructor() {
        this._phase = {kind: 'resident'};
    }

    /** The daemon is stopped by us, so snapd is asked often. */
    get aside() {
        return this._phase.kind === 'aside';
    }

    /** Take back a 'stop' that was not carried out. */
    cancel() {
        this._phase = {kind: 'resident'};
    }

    /**
     * @param {number} now - milliseconds from any fixed start.
     * @param {{held: boolean, childrenGone: boolean, daemonUp: boolean, others?: boolean}} input
     * @returns {'stop'|'start'|null}
     */
    decide(now, {held, childrenGone, daemonUp, others = false}) {
        const phase = this._phase;
        if (phase.kind === 'resident') {
            if (held && childrenGone && daemonUp && !others) {
                this._phase = {kind: 'aside', since: now, released: null};
                return 'stop';
            }
            return null;
        }
        if (phase.kind === 'aside') {
            if (daemonUp) {
                this._phase = {kind: 'resident'};
                return null;
            }
            const released = held ? null : (phase.released ?? now);
            this._phase = {kind: 'aside', since: phase.since, released};
            if (released !== null && now - released >= GRACE_MS) {
                this._phase = {kind: 'resident'};
                return 'start';
            }
            if (held && now - phase.since >= STUCK_MS) {
                this._phase = {kind: 'cooling', until: now + COOL_MS};
                return 'start';
            }
            return null;
        }
        if (now >= phase.until)
            this._phase = {kind: 'resident'};
        return null;
    }
}
