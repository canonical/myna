// sessionKeys.test.js - when Escape is held, and the grab itself, against a
// stand-in display that routes a pressed key like mutter does.
//
//     gjs -m test/sessionKeys.test.js        (from extensions/myna-shell/)

import System from 'system';

import {EscapeFollower, GnomeSessionKeys, wantsEscape} from '../sessionKeys.js';

let failures = 0;

function eq(name, actual, expected) {
    if (JSON.stringify(actual) === JSON.stringify(expected))
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}: got ${JSON.stringify(actual)}, want ${JSON.stringify(expected)}`);
    }
}

const activity = kind => JSON.stringify({kind, text: 'x', since_ms: 0});

eq('listening is the application\'s', wantsEscape(activity('listening')), false);
for (const kind of ['transcribing', 'step', 'delivering'])
    eq(`${kind} holds Escape`, wantsEscape(activity(kind)), true);
eq('nothing running', wantsEscape(''), false);
eq('unreadable', wantsEscape('{'), false);
eq('no kind', wantsEscape('{}'), false);

/** A display that grabs like mutter: a press goes to the one grab, else to the app. */
class Desk {
    constructor({refuse = false} = {}) {
        this.refuse = refuse;
        this.grabbed = new Set();
        this.handlers = new Map();
        this.next = 1;
        this.app = 0;
        this.allowed = [];
        this.flags = null;
    }

    grab_accelerator(accelerator, flags) {
        this.flags = flags;
        if (this.refuse || accelerator !== 'Escape')
            return 0;
        const action = 100 + this.next++;
        this.grabbed.add(action);
        return action;
    }

    ungrab_accelerator(action) {
        return this.grabbed.delete(action);
    }

    connect(signal, handler) {
        const id = this.next++;
        this.handlers.set(id, handler);
        return id;
    }

    disconnect(id) {
        this.handlers.delete(id);
    }

    press() {
        const [action] = [...this.grabbed];
        if (action === undefined) {
            this.app++;
            return;
        }
        for (const handler of this.handlers.values())
            handler(this, action, 0, 0);
    }
}

function backend(desk) {
    return new GnomeSessionKeys({
        display: desk,
        wm: {allowKeybinding: (name, modes) => desk.allowed.push([name, modes])},
        bindingName: action => `external-grab-${action}`,
        flags: 8,
        modes: 1,
    });
}

{
    const desk = new Desk();
    desk.press();
    eq('an ungrabbed press reaches the application', desk.app, 1);
    let presses = 0;
    const release = backend(desk).grab(() => presses++);
    desk.press();
    desk.press();
    eq('a grabbed press goes to the session', presses, 2);
    eq('and not to the application', desk.app, 1);
    eq('the binding is allowed in the asked modes', desk.allowed[0][1], 1);
    eq('a held key is not repeated', desk.flags, 8);
    release();
    release();
    desk.press();
    eq('releasing gives the key back, once', [presses, desk.app], [2, 2]);
    eq('no handler is left behind', desk.handlers.size, 0);
    const again = backend(desk).grab(() => presses++);
    desk.press();
    eq('it can be grabbed again', presses, 3);
    again();
}

eq('a refused grab is null', backend(new Desk({refuse: true})).grab(() => {}), null);

/** A daemon proxy whose cached Activity the test sets. */
class FakeProxy {
    constructor() {
        this.present = true;
        this.activity = '';
        this.handlers = [];
        this.proxy = {
            connectObject: (signal, handler) => this.handlers.push(handler),
            disconnectObject: () => { this.handlers = []; },
            get_cached_property: () => ({unpack: () => this.activity}),
        };
    }

    set(json) {
        this.activity = json;
        this.handlers.forEach(h => h());
    }
}

{
    const desk = new Desk();
    const proxy = new FakeProxy();
    let reported = 0;
    const follower = new EscapeFollower({
        proxy, keys: backend(desk), report: () => reported++,
    });
    follower.enable();
    proxy.set(activity('listening'));
    desk.press();
    eq('while listening Escape is the application\'s', [reported, desk.app], [0, 1]);
    proxy.set(activity('transcribing'));
    proxy.set(activity('step'));
    proxy.set(activity('delivering'));
    eq('one grab for the whole run', desk.grabbed.size, 1);
    desk.press();
    eq('a press during processing is reported', [reported, desk.app], [1, 1]);
    proxy.set('');
    eq('given back when nothing runs', desk.grabbed.size, 0);
    desk.press();
    eq('and the application has it again', [reported, desk.app], [1, 2]);
    proxy.set(activity('step'));
    proxy.present = false;
    proxy.set(activity('step'));
    eq('a daemon that is gone releases it', desk.grabbed.size, 0);
    proxy.present = true;
    proxy.set(activity('step'));
    follower.disable();
    eq('disabling releases it', desk.grabbed.size, 0);
}

{
    const desk = new Desk({refuse: true});
    const proxy = new FakeProxy();
    const logs = [];
    const follower = new EscapeFollower({
        proxy, keys: backend(desk), report: () => {}, log: m => logs.push(m),
    });
    follower.enable();
    proxy.set(activity('step'));
    eq('a refusal is logged and the extension carries on', logs.length > 0, true);
}

if (failures > 0)
    System.exit(1);
