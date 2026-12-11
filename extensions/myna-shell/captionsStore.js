// captionsStore.js - where people left the caption boxes, kept across logins.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {parseLayouts, serializeLayouts} from './captionsPlace.js';

Gio._promisify(Gio.File.prototype, 'load_contents_async', 'load_contents_finish');

/** The remembered places in `path`; none when it is not there or unreadable. */
export async function loadLayouts(path, cancellable = null) {
    try {
        const [bytes] = await Gio.File.new_for_path(path).load_contents_async(cancellable);
        return parseLayouts(new TextDecoder().decode(bytes));
    } catch {
        return {};
    }
}

export function saveLayouts(path, layouts) {
    try {
        GLib.mkdir_with_parents(GLib.path_get_dirname(path), 0o755);
        GLib.file_set_contents(path, serializeLayouts(layouts));
    } catch (e) {
        console.log(`[myna-shell] captions layout not saved: ${e.message ?? e}`);
    }
}
