// idleExit.js - the renderer that quits when idle and the host that starts it
// again when the daemon next has something to show.
//
// A snap app left running keeps snapd from refreshing its snap, and the
// renderer is one: it stays up all session for a pill that is hidden almost
// all of it. So the host asks the renderer to quit after a hidden stretch
// (MYNA_HUD_IDLE_EXIT_S, which a renderer that does not know it ignores and
// stays resident) and treats a clean exit as that, not as a crash.
//
// No shell imports, so a test can run it.

export const IDLE_EXIT_ENV = 'MYNA_HUD_IDLE_EXIT_S';

/** How long the pill stays hidden before the renderer quits. */
export const IDLE_EXIT_SECONDS = 20;

/**
 * Whether a renderer that has exited did so by itself, on request.
 * @param {{get_if_exited: function():boolean,
 *          get_exit_status: function():number}} subprocess
 * @param {boolean} asked - the host set IDLE_EXIT_ENV for this launch.
 */
export function quitWhenIdle(subprocess, asked) {
    return asked && subprocess.get_if_exited() && subprocess.get_exit_status() === 0;
}

/**
 * Whether the daemon has something for a pill: a state other than idle, or a
 * running activity. Empty or unreadable is no.
 * @param {string|null} state - the daemon's `State`.
 * @param {string|null} activityJson - the daemon's `Activity`.
 */
export function wantsPill(state, activityJson) {
    if (state && state !== 'idle')
        return true;
    if (!activityJson)
        return false;
    try {
        return typeof JSON.parse(activityJson)?.kind === 'string';
    } catch {
        return false;
    }
}
