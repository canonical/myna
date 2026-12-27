// respawn.test.js — GJS contract test for the renderer supervision policy
// (feature 004-gnome-shell-indicator, 2026-08-26 architecture revision;
// contract extension.md XH3, FR-026, SC-016). Pure: the caller owns the
// clock and the spawning; this is only the decision.
//
//     gjs -m test/respawn.test.js        (from extensions/myna-shell/)

import System from 'system';

import {
    BASE_BACKOFF_MS,
    HEALTHY_UPTIME_MS,
    MAX_BACKOFF_MS,
    RESTART_BUDGET,
    SLOW_BASE_BACKOFF_MS,
    SLOW_MAX_BACKOFF_MS,
    initialState,
    planRestart,
} from '../respawn.js';

let failures = 0;

function check(name, condition) {
    if (condition)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

function eq(name, actual, expected) {
    check(`${name} (got ${JSON.stringify(actual)})`, actual === expected);
}

// --- FR-026: an unexpected exit restarts, after a bounded wait ------------

{
    const first = planRestart(initialState(), {expected: false, uptimeMs: 200});
    check('XH3 an unexpected exit restarts', first.restart === true);
    eq('XH3 the first retry waits the base backoff', first.delayMs, BASE_BACKOFF_MS);
    check('XH3 the first failure is a fast retry', first.slow === false);
}

// --- XH3: backoff grows, but stays bounded -------------------------------

{
    let state = initialState();
    const delays = [];
    for (let i = 0; i < RESTART_BUDGET; i++) {
        const plan = planRestart(state, {expected: false, uptimeMs: 100});
        delays.push(plan.delayMs);
        state = {consecutiveFailures: plan.consecutiveFailures};
    }
    check('XH3 backoff is non-decreasing',
        delays.every((d, i) => i === 0 || d >= delays[i - 1]));
    check('XH3 backoff grows (it is not a flat retry loop)',
        delays[delays.length - 1] > delays[0]);
    check('XH3 backoff never exceeds the cap',
        delays.every(d => d <= MAX_BACKOFF_MS));

    // Past the budget: never dormant, a slow capped retry that says so once.
    const slow = [];
    for (let i = 0; i < 12; i++) {
        const plan = planRestart(state, {expected: false, uptimeMs: 100});
        slow.push(plan);
        state = {consecutiveFailures: plan.consecutiveFailures};
    }
    check('XH3 a failing renderer is retried forever, never dormant',
        slow.every(p => p.restart === true));
    eq('XH3 the first slow retry waits 30 s', slow[0].delayMs, SLOW_BASE_BACKOFF_MS);
    eq('XH3 the slow retry doubles', slow[1].delayMs, 2 * SLOW_BASE_BACKOFF_MS);
    check('XH3 the slow retry is capped at 5 min',
        slow.every(p => p.delayMs <= SLOW_MAX_BACKOFF_MS) &&
        slow[slow.length - 1].delayMs === SLOW_MAX_BACKOFF_MS);
    eq('XH3 the state change is announced once',
        slow.filter(p => p.enteredSlow).length, 1);
    check('XH3 ... on the first slow retry', slow[0].enteredSlow);
}

// --- XH3: a display that is 20 s late still gets a HUD, soon after ---------

{
    // The renderer dies 1 s after each launch until the display is up at
    // t = 20 s; the first launch after that one succeeds.
    const DISPLAY_UP_MS = 20000;
    let now = 0;
    let state = initialState();
    let launches = 0;
    let appearedAt = null;
    while (appearedAt === null && now < 3600000) {
        launches++;
        if (now >= DISPLAY_UP_MS) {
            appearedAt = now;
            break;
        }
        now += 1000;
        const plan = planRestart(state, {expected: false, uptimeMs: 1000});
        state = {consecutiveFailures: plan.consecutiveFailures};
        check(`late display: failure ${launches} is retried`, plan.restart);
        now += plan.delayMs;
    }
    check('late display: the HUD appears', appearedAt !== null);
    check(`late display: ... within 30 s of the display (waited ${(appearedAt - DISPLAY_UP_MS) / 1000} s)`,
        appearedAt - DISPLAY_UP_MS <= 30000);
}

// --- XH3: an expected exit is never restarted ----------------------------

{
    const stopped = planRestart({consecutiveFailures: 3}, {expected: true, uptimeMs: 5000});
    check('XH3 disable()/shutdown never respawns', stopped.restart === false);
    check('XH3 ... and is not a slow retry either', stopped.slow === false);
    eq('XH3 an expected exit clears the tally', stopped.consecutiveFailures, 0);
}

// --- XH3: a healthy run resets the budget --------------------------------

{
    const afterLongRun = planRestart(
        {consecutiveFailures: RESTART_BUDGET},
        {expected: false, uptimeMs: HEALTHY_UPTIME_MS + 1});
    check('XH3 a crash after a healthy run is a fresh incident, not a slow retry',
        afterLongRun.restart === true);
    eq('XH3 ... and its tally restarts at one', afterLongRun.consecutiveFailures, 1);
    eq('XH3 ... with the base backoff again', afterLongRun.delayMs, BASE_BACKOFF_MS);
}

print(failures === 0 ? 'PASS respawn.test.js' : `FAIL respawn.test.js: ${failures} failure(s)`);
System.exit(failures === 0 ? 0 : 1);
