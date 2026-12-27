// clipboard.js - owns the desktop clipboard for the daemon's Clipboard output.
//
// The daemon is confined and never focused, so it cannot set the selection.
// It publishes the id of a request in the `ClipboardRequest` property; this
// fetches the text once with `TakeClipboard(id)`, sets the selection from
// inside the compositor, and says whether it worked with
// `ClipboardOwned(id, ok)`. The text is never broadcast.
//
// `setText` is injected so the contract is testable outside a running Shell
// (the Shell passes St.Clipboard's CLIPBOARD set_text).

import GLib from 'gi://GLib';

const PROPERTY = 'ClipboardRequest';

export class ClipboardOwner {
    /**
     * @param {object} deps
     * @param {DictationProxy} deps.proxy - the shared daemon proxy.
     * @param {function(string):void} deps.setText - replace the clipboard.
     * @param {function(string):void} [deps.log]
     */
    constructor({proxy, setText, log = () => {}}) {
        this._proxy = proxy;
        this._setText = setText;
        this._log = log;
        this._enabled = false;
        this._watch = 0;
        this._watched = null;
    }

    enable() {
        if (this._enabled)
            return;
        this._enabled = true;
        this._proxy.whenReady(() => {
            // Off and on again before the proxy existed queues two waiters.
            if (!this._enabled || this._watch)
                return;
            this._watched = this._proxy.proxy;
            this._watch = this._watched.connect('g-properties-changed',
                (p, changed) => this._onChanged(changed));
        });
    }

    disable() {
        this._enabled = false;
        if (this._watch)
            this._watched.disconnect(this._watch);
        this._watch = 0;
        this._watched = null;
    }

    _onChanged(changed) {
        const request = changed.lookup_value(PROPERTY, null);
        const id = request?.unpack();
        if (id)
            this._take(id);
    }

    _take(id) {
        const proxy = this._proxy.proxy;
        proxy.call('TakeClipboard', new GLib.Variant('(s)', [id]), 0, 3000, null,
            (source, res) => {
                let text;
                try {
                    text = source.call_finish(res).deepUnpack()[0];
                } catch (e) {
                    // Another owner took it first, or it expired.
                    this._log(`TakeClipboard ${id}: ${e.message ?? e}`);
                    return;
                }
                let ok = false;
                try {
                    this._setText(text);
                    ok = true;
                } catch (e) {
                    this._log(`setting the clipboard failed: ${e.message ?? e}`);
                }
                this._answer(id, ok);
            });
    }

    _answer(id, ok) {
        this._proxy.proxy?.call('ClipboardOwned',
            new GLib.Variant('(sb)', [id, ok]), 0, -1, null, (source, res) => {
                try {
                    source.call_finish(res);
                } catch (e) {
                    this._log(`ClipboardOwned ${id}: ${e.message ?? e}`);
                }
            });
    }
}
