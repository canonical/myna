// hoverFade.js - whether the pointer is over the pill, and when to look.
//
// Pure: the host hands it the pill's frame, the pointer and what to do with
// the answer. The pointer is tested only where the pill really is, so the
// host asks after placing it: a window adopted at 0,0 is "under" a pointer
// resting in the top-left corner until it is moved away.

import {pointerOverFrame} from './place.js';

export class HoverFade {
    /**
     * @param {object} deps
     * @param {() => ?{x: number, y: number, width: number, height: number}} deps.frame
     * @param {() => {x: number, y: number}} deps.pointer
     * @param {(over: boolean) => void} deps.fade  called when the answer changes
     */
    constructor({frame, pointer, fade}) {
        this._frame = frame;
        this._pointer = pointer;
        this._fade = fade;
        this._over = false;
    }

    /** Test the pointer against the pill where it is now. */
    refresh() {
        const over = pointerOverFrame(this._frame(), this._pointer());
        if (over === this._over)
            return;
        this._over = over;
        this._fade(over);
    }

    /** Forget the answer, for a pill that is gone. */
    reset() {
        this._over = false;
    }
}
