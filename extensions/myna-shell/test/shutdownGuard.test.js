// shutdownGuard.test.js — nothing is launched once Mutter is shutting down.
//
//     gjs -m test/shutdownGuard.test.js        (from extensions/myna-shell/)

import System from 'system';

import {ShutdownGuard} from '../shutdownGuard.js';

let failures = 0;
function check(name, cond) {
    if (cond)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

// A stand-in for Meta.Context: connectObject/disconnectObject keyed by owner.
function stubContext() {
    const handlers = new Map();
    return {
        handlers,
        connectObject(signal, callback, owner) {
            handlers.set(owner, {signal, callback});
        },
        disconnectObject(owner) {
            handlers.delete(owner);
        },
        emit(signal) {
            for (const h of [...handlers.values()]) {
                if (h.signal === signal)
                    h.callback();
            }
        },
    };
}

{
    const context = stubContext();
    const guard = new ShutdownGuard(context);
    check('the Shell is up before it is watched', guard.down === false);
    guard.watch();
    check('it listens for prepare-shutdown', context.handlers.size === 1);
    check('the Shell is still up before the signal', guard.down === false);
    context.emit('prepare-shutdown');
    check('prepare-shutdown marks the Shell as going down', guard.down === true);
    guard.unwatch();
    check('unwatch drops the handler', context.handlers.size === 0);
    guard.watch();
    check('a new enable starts from the Shell up', guard.down === false);
}

{
    const guard = new ShutdownGuard(null);
    guard.watch();
    guard.unwatch();
    check('without a context the Shell is never reported down', guard.down === false);
}

{
    const context = stubContext();
    const guard = new ShutdownGuard(context);
    guard.watch();
    context.emit('started');
    check('other context signals are ignored', guard.down === false);
}

print(failures === 0 ? 'PASS shutdownGuard.test.js' : `FAIL shutdownGuard.test.js: ${failures} failure(s)`);
System.exit(failures === 0 ? 0 : 1);
