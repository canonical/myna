// hoverFade.test.js - the hover fade asks where the pill is, not where it was.
//
//     gjs -m test/hoverFade.test.js        (from extensions/myna-shell/)

import System from 'system';

import {HoverFade} from '../hoverFade.js';

let failures = 0;
function check(name, cond) {
    if (cond)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

function rig(pointer) {
    const state = {frame: {x: 0, y: 0, width: 240, height: 60}, faded: []};
    const hover = new HoverFade({
        frame: () => state.frame,
        pointer: () => pointer,
        fade: over => state.faded.push(over),
    });
    return {state, hover};
}

{
    // The window is adopted at 0,0 and placed afterwards: a pointer resting
    // in the corner is over it only until it is placed.
    const {state, hover} = rig({x: 0, y: 0});
    state.frame = {x: 1160, y: 1340, width: 240, height: 60};
    hover.refresh();
    check('a pointer in the corner leaves a placed pill solid',
        state.faded.length === 0);
}

{
    // The pill appears under a resting pointer: it fades.
    const {state, hover} = rig({x: 1200, y: 1360});
    state.frame = {x: 1160, y: 1340, width: 240, height: 60};
    hover.refresh();
    check('a pointer over the placed pill fades it',
        JSON.stringify(state.faded) === '[true]');
    hover.refresh();
    check('asking again changes nothing', state.faded.length === 1);
}

{
    // The pill moves from under the pointer: it comes back.
    const {state, hover} = rig({x: 1200, y: 1360});
    state.frame = {x: 1160, y: 1340, width: 240, height: 60};
    hover.refresh();
    state.frame = {x: 100, y: 1340, width: 240, height: 60};
    hover.refresh();
    check('moving away from the pointer restores it',
        JSON.stringify(state.faded) === '[true,false]');
    hover.reset();
    state.frame = {x: 1160, y: 1340, width: 240, height: 60};
    hover.refresh();
    check('a reset pill fades again when the pointer is over it',
        state.faded.length === 3);
}

print(failures === 0 ? 'PASS hoverFade.test.js' : `FAIL hoverFade.test.js: ${failures} failure(s)`);
System.exit(failures === 0 ? 0 : 1);
