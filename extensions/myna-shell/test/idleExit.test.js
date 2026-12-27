// idleExit.test.js - the idle-exit decisions host.js makes.
//
//     gjs -m test/idleExit.test.js        (from extensions/myna-shell/)

import System from 'system';

import {IDLE_EXIT_ENV, IDLE_EXIT_SECONDS, quitWhenIdle, wantsPill} from '../idleExit.js';

let failures = 0;
function check(name, cond) {
    if (cond)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

const exited = status => ({get_if_exited: () => true, get_exit_status: () => status});
const killed = {get_if_exited: () => false, get_exit_status: () => 0};

check('the env name is the one the renderer reads', IDLE_EXIT_ENV === 'MYNA_HUD_IDLE_EXIT_S');
check('the period is whole seconds above zero',
    Number.isInteger(IDLE_EXIT_SECONDS) && IDLE_EXIT_SECONDS > 0);

check('a clean exit of a renderer asked to quit idle is that',
    quitWhenIdle(exited(0), true));
check('a clean exit of a renderer not asked is a surprise',
    !quitWhenIdle(exited(0), false));
check('a failing exit is a crash', !quitWhenIdle(exited(1), true));
check('a signal is a crash', !quitWhenIdle(killed, true));

check('an idle daemon has no pill to show', !wantsPill('idle', null));
check('no state and no activity has none', !wantsPill(null, ''));
check('recording wants a pill', wantsPill('recording', null));
check('an error wants a pill', wantsPill('error', ''));
check('a running activity wants a pill under an idle state',
    wantsPill('idle', '{"kind":"processing"}'));
check('an unreadable activity does not', !wantsPill('idle', '{not json'));
check('an activity with no kind does not', !wantsPill('idle', '{}'));

if (failures) {
    print(`${failures} failed`);
    System.exit(1);
}
