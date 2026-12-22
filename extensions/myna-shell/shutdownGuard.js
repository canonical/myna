// shutdownGuard.js — whether the Shell is going down. No `gi://` imports:
// host.js passes `global.context`, the test passes a stub.
//
// Mutter emits `prepare-shutdown` on its context before it tears the
// compositor down. Starting a trusted Wayland client after that point gave a
// Shell SIGSEGV in Meta.WaylandClient at logout, so nothing is launched once
// it has fired.

export class ShutdownGuard {
    /** @param {object|null} context - Meta.Context (or a stub with
     * connectObject/disconnectObject); null where there is none. */
    constructor(context) {
        this._context = context ?? null;
        this._down = false;
    }

    /** Whether the Shell has begun shutting down. */
    get down() {
        return this._down;
    }

    watch() {
        this._down = false;
        this._context?.connectObject?.('prepare-shutdown', () => {
            this._down = true;
        }, this);
    }

    unwatch() {
        this._context?.disconnectObject?.(this);
    }
}
