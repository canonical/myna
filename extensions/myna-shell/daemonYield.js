// daemonYield.js - the daemon stepping aside for a held refresh (#38).
//
// snapd waits for every cgroup of the snap to end before it tries a held
// refresh again, services included, so once the renderer has quit the daemon
// is the last thing in the way. While nothing is going on the Shell stops it,
// the refresh lands and snapd starts it on the new revision. The same rules
// as hud_host/daemon_yield.rs: never leave a person without a daemon, so it
// is started again when the hold is let go without a refresh, and when the
// refresh does not come.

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
     * @param {{held: boolean, childrenGone: boolean, daemonUp: boolean}} input
     * @returns {'stop'|'start'|null}
     */
    decide(now, {held, childrenGone, daemonUp}) {
        const phase = this._phase;
        if (phase.kind === 'resident') {
            if (held && childrenGone && daemonUp) {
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
