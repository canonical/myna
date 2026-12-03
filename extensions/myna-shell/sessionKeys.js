// sessionKeys.js - Escape, held for the daemon while a dictation is being
// processed (the `session_keys` platform contract, GNOME's backend).
//
// The daemon decides what a press means (one skips the running step, two
// within a short window cancel the dictation); this only holds the key from
// the moment the microphone closes until the dictation is delivered, and
// reports each press with `Escape()`. While the user is still talking, and
// whenever nothing runs, Escape belongs to the focused application: the key
// is grabbed only for that span and ungrabbed after.
//
// No shell imports, so a test can run it: the shell objects come in through
// the constructor.

/**
 * Whether the daemon's `Activity` property says a session needs Escape: any
 * phase but listening. Empty (nothing running) or unreadable is no.
 * @param {string} json
 * @returns {boolean}
 */
export function wantsEscape(json) {
    if (!json)
        return false;
    try {
        const kind = JSON.parse(json)?.kind;
        return typeof kind === 'string' && kind !== 'listening';
    } catch {
        return false;
    }
}

/** Takes a key with mutter's accelerator grab. */
export class GnomeSessionKeys {
    /**
     * @param {object} deps
     * @param {object} deps.display - global.display.
     * @param {object} deps.wm - Main.wm, which must allow the binding.
     * @param {function(number):string} deps.bindingName -
     *     Meta.external_binding_name_for_action.
     * @param {number} deps.flags - Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
     *     so a held key is one press.
     * @param {number} deps.modes - Shell.ActionMode.NORMAL: not while a menu
     *     or a dialog has the keyboard, which Escape closes.
     */
    constructor({display, wm, bindingName, flags, modes}) {
        this._display = display;
        this._wm = wm;
        this._bindingName = bindingName;
        this._flags = flags;
        this._modes = modes;
    }

    get capabilities() {
        return {grab: true};
    }

    /**
     * Take Escape until the returned function is called.
     * @param {function():void} onPress
     * @returns {function():void|null} the release, or null when mutter
     *     refused (something else holds the key).
     */
    grab(onPress) {
        const action = this._display.grab_accelerator('Escape', this._flags);
        if (!action)
            return null;
        this._wm.allowKeybinding(this._bindingName(action), this._modes);
        const handler = this._display.connect('accelerator-activated',
            (_display, activated) => {
                if (activated === action)
                    onPress();
            });
        let released = false;
        return () => {
            if (released)
                return;
            released = true;
            this._display.disconnect(handler);
            this._display.ungrab_accelerator(action);
        };
    }
}

/** Holds Escape for exactly as long as the daemon's activity wants it. */
export class EscapeFollower {
    /**
     * @param {object} deps
     * @param {DictationProxy} deps.proxy - the shared daemon proxy.
     * @param {GnomeSessionKeys} deps.keys
     * @param {function():void} deps.report - tells the daemon of one press.
     * @param {function(string):void} [deps.log]
     */
    constructor({proxy, keys, report, log = () => {}}) {
        this._proxy = proxy;
        this._keys = keys;
        this._report = report;
        this._log = log;
        this._release = null;
    }

    enable() {
        this._proxy.proxy.connectObject('g-properties-changed',
            () => this._reflect(), this);
        this._proxy.proxy.connectObject('notify::g-name-owner',
            () => this._reflect(), this);
        this._reflect();
    }

    disable() {
        this._proxy.proxy?.disconnectObject(this);
        this._give();
    }

    _cachedActivity() {
        try {
            return this._proxy.proxy.get_cached_property('Activity')?.unpack() ?? '';
        } catch {
            return '';
        }
    }

    _reflect() {
        // A daemon that is gone has nothing to deliver.
        const wanted = this._proxy.present && wantsEscape(this._cachedActivity());
        if (wanted && !this._release) {
            this._release = this._keys.grab(() => this._report());
            if (!this._release)
                this._log('Escape is held by something else; not taken');
        } else if (!wanted) {
            this._give();
        }
    }

    _give() {
        this._release?.();
        this._release = null;
    }
}
