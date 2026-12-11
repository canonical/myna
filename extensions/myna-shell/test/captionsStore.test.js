// captionsStore.test.js - GJS contract test for where the caption boxes were
// left: what one session saves, the next reads back.
//
//     gjs -m test/captionsStore.test.js        (from extensions/myna-shell/)

import GLib from 'gi://GLib';
import System from 'system';

import {loadLayouts, saveLayouts} from '../captionsStore.js';

let failures = 0;

function eq(name, actual, expected) {
    const a = JSON.stringify(actual);
    const e = JSON.stringify(expected);
    if (a === e) {
        print(`ok   ${name}`);
    } else {
        failures++;
        print(`FAIL ${name}: got ${a}, want ${e}`);
    }
}

const dir = GLib.dir_make_tmp('myna-captions-XXXXXX');
const path = GLib.build_filenamev([dir, 'myna-shell', 'captions-layout.json']);
const left = {talk: {monitor: 1, fx: 0.25, fb: 0.5, width: 0.4, lines: 3}};

const loop = new GLib.MainLoop(null, false);
(async () => {
    eq('nothing is remembered before a box is moved', await loadLayouts(path), {});
    saveLayouts(path, left);
    eq('a box left somewhere is read back', await loadLayouts(path), left);
})().catch(e => {
    failures++;
    print(`FAIL ${e}`);
}).finally(() => loop.quit());
loop.run();

GLib.unlink(path);
GLib.rmdir(GLib.path_get_dirname(path));
GLib.rmdir(dir);

System.exit(failures ? 1 : 0);
