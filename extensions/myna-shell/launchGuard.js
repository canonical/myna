// launchGuard.js — the privileged launch's watchdog policy (feature
// 004-gnome-shell-indicator; contract extension.md XH2/XH3). Pure: no gi
// imports, so the race that bit the first version is pinned by
// test/host.test.js.
//
// The guard is armed BEFORE the reuse decision, not only before the spawn:
// NameHasOwner can report an owner that exits before the name watcher's
// initial state report arrives. That report says "no owner" and is
// deliberately ignored (it is the watcher's starting point, not evidence
// that the renderer never existed), so it must not clear the guard. Only an
// owner the watcher actually saw disarms it; a deadline that fires while
// armed is a failed launch and must relaunch.

export class LaunchGuard {
    constructor() {
        this._armed = false;
        this._owned = false;
    }

    /** Arm for a launch (or a reuse attempt). Safe to call for a retry. */
    arm() {
        this._armed = true;
        this._owned = false;
    }

    /** The watcher confirmed the renderer owns its name: disarm. */
    owned() {
        this._owned = true;
        this._armed = false;
    }

    /** The watcher reported its initial "no owner" state. Not evidence that
     * the renderer never existed, so the guard stays armed. */
    initialNoOwner() {}

    /** The deadline fired: whether this is a failed launch. Consumes the
     * arm so a stale timer cannot count twice. */
    expired() {
        const failed = this._armed;
        this._armed = false;
        return failed;
    }

    /** Teardown: no deadline from this generation may count. */
    cancel() {
        this._armed = false;
        this._owned = false;
    }

    /** Whether a launch is still waiting for the watcher to confirm it. */
    get armed() {
        return this._armed;
    }
}
