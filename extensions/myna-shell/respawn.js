// respawn.js — PURE supervision policy for the renderer subprocess (feature
// 004-gnome-shell-indicator, 2026-08-26 architecture revision; FR-026;
// contract extension.md XH3). No Shell/gi imports — the caller owns the
// clock and the actual spawning, this decides only *whether* and *how long
// to wait* (test/respawn.test.js).
//
// The user must never have to relaunch the indicator by hand, and a login
// can lose a race with the display for longer than any short budget, so
// the policy never gives up: fast retries first, then a slow capped
// retry (30 s growing to 5 min) for as long as the daemon is there.

/** First retry delay (ms); each subsequent retry doubles it. */
export const BASE_BACKOFF_MS = 500;
/** Never wait longer than this between fast retries (ms). */
export const MAX_BACKOFF_MS = 30000;
/** How many consecutive failures get the fast backoff. */
export const RESTART_BUDGET = 5;
/** First slow retry delay (ms), doubling up to SLOW_MAX_BACKOFF_MS. */
export const SLOW_BASE_BACKOFF_MS = 30000;
/** The longest wait between slow retries (ms). */
export const SLOW_MAX_BACKOFF_MS = 300000;
/** A process that stayed up at least this long counts as healthy, and
 * resets the budget: a crash after ten minutes of use is a fresh incident,
 * not a continuation of an old one. */
export const HEALTHY_UPTIME_MS = 60000;

/**
 * The supervision decision for an exit.
 *
 * @param {object} state - the caller's running tally.
 * @param {number} state.consecutiveFailures - failures since the last
 *     healthy run (start at 0).
 * @param {object} exitInfo
 * @param {boolean} exitInfo.expected - true when the host asked the process
 *     to stop (disable(), Shell shutdown) — never respawn those.
 * @param {number} exitInfo.uptimeMs - how long the process ran.
 * @returns {{restart: boolean, delayMs: number, consecutiveFailures: number,
 *     slow: boolean, enteredSlow: boolean}} the decision plus the tally to carry forward.
 */
export function planRestart(state, {expected, uptimeMs}) {
    if (expected) {
        return {
            restart: false,
            delayMs: 0,
            consecutiveFailures: 0,
            slow: false,
            enteredSlow: false,
        };
    }

    // A run that lasted long enough to be useful clears the tally, so
    // long-lived sessions never accumulate their way into dormancy.
    const priorFailures = uptimeMs >= HEALTHY_UPTIME_MS ? 0 : state.consecutiveFailures;
    const consecutiveFailures = priorFailures + 1;

    if (consecutiveFailures > RESTART_BUDGET) {
        const delayMs = Math.min(
            SLOW_MAX_BACKOFF_MS,
            SLOW_BASE_BACKOFF_MS * Math.pow(2, consecutiveFailures - RESTART_BUDGET - 1));
        return {
            restart: true,
            delayMs,
            consecutiveFailures,
            slow: true,
            enteredSlow: consecutiveFailures === RESTART_BUDGET + 1,
        };
    }

    const delayMs = Math.min(
        MAX_BACKOFF_MS, BASE_BACKOFF_MS * Math.pow(2, consecutiveFailures - 1));
    return {restart: true, delayMs, consecutiveFailures, slow: false, enteredSlow: false};
}

/** The tally a freshly-enabled host starts from. */
export function initialState() {
    return {consecutiveFailures: 0};
}
