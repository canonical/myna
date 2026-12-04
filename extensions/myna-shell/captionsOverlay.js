// captionsOverlay.js - live captions drawn by the shell, above every window.
//
// The daemon publishes what each switched-on captions setup hears as the
// `Captions` property, and whether to draw them as `CaptionsShown`. One box
// per setup, each its own place and size. A window cannot stay above a
// fullscreen one on Wayland; shell chrome can.

import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {
    DEFAULT_LINES, DEFAULT_WIDTH, bodyOf, boxHeight, clampWidth, finishedSentences, layoutFromRect,
    markupOf, nearRect, parseCaptions, parseLayouts, placeBox, resizedBox, serializeLayouts,
    splitStable, stackDefault, trackQuiet,
} from './captionsPlace.js';
import {FALLBACK_BOTTOM} from './draftPlace.js';

const PADDING_X = 20;
const PADDING_Y = 14;
const HOVER_SLACK = 10;
const HIDE_GRIP_MS = 700;
const POINTER_POLL_MS = 80;
const GRIP = {width: 56, height: 14};
const CORNER = 26;

// The HUD pill's colour, as the draft bubble's.
const BOX_STYLE = [
    'background-color: #2f2f2f',
    `border-radius: 20px`,
    'color: #ffffff',
].join('; ');
const BODY_STYLE = 'font-family: "Ubuntu Sans"; font-weight: 500; font-size: 26pt; color: #ffffff';
const STATUS_STYLE = 'font-size: 12pt; color: #c8c8c8';
const GRIP_STYLE = 'background-color: #8a8a8a; border-radius: 7px';
const CORNER_STYLE = 'background-color: #8a8a8a; border-radius: 4px 4px 14px 4px';

const DOT = {
    listening: '#3cb371',
    starting: '#3c8cd2',
    waiting: '#e6a23c',
    failed: '#d9534f',
    unavailable: '#d9534f',
};

const LAYOUT_FILE = GLib.build_filenamev(
    [GLib.get_user_config_dir(), 'myna-shell', 'captions-layout.json']);

function loadLayouts() {
    try {
        const [ok, bytes] = GLib.file_get_contents(LAYOUT_FILE);
        return ok ? parseLayouts(new TextDecoder().decode(bytes)) : {};
    } catch {
        return {};
    }
}

function saveLayouts(layouts) {
    try {
        GLib.mkdir_with_parents(GLib.path_get_dirname(LAYOUT_FILE), 0o755);
        GLib.file_set_contents(LAYOUT_FILE, serializeLayouts(layouts));
    } catch (e) {
        console.log(`[myna-shell] captions layout not saved: ${e.message ?? e}`);
    }
}

function esc(text) {
    return GLib.markup_escape_text(text, -1);
}

class CaptionBox {
    constructor(id, overlay) {
        this.id = id;
        this._overlay = overlay;
        this.caption = null;
        this.body = null;
        this.settings = {width: DEFAULT_WIDTH, lines: DEFAULT_LINES};
        this.rect = {x: 0, y: 0, width: 0, height: 0};
        this._dragging = null;
        this._hideId = 0;

        this.actor = new St.Widget({
            style: BOX_STYLE,
            layout_manager: new Clutter.FixedLayout(),
            reactive: false,
            can_focus: false,
            visible: false,
            clip_to_allocation: true,
            accessible_role: Atk.Role.LABEL,
        });
        this.status = new St.BoxLayout({style: STATUS_STYLE, reactive: false});
        this.dot = new St.Label({text: '\u25cf', style: 'padding-right: 8px'});
        this.name = new St.Label({x_expand: true});
        this.name.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this.status.add_child(this.dot);
        this.status.add_child(this.name);
        this.view = new St.Widget({
            layout_manager: new Clutter.FixedLayout(),
            clip_to_allocation: true,
            reactive: false,
        });
        this.words = new St.Label({style: BODY_STYLE, reactive: false});
        const text = this.words.clutter_text;
        text.line_wrap = true;
        text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        text.ellipsize = Pango.EllipsizeMode.NONE;
        text.use_markup = true;
        this.view.add_child(this.words);
        this.actor.add_child(this.status);
        this.actor.add_child(this.view);

        this.grip = new St.Widget({style: GRIP_STYLE, reactive: true, visible: false,
            width: GRIP.width, height: GRIP.height, can_focus: false});
        this.corner = new St.Widget({style: CORNER_STYLE, reactive: true, visible: false,
            width: CORNER, height: CORNER, can_focus: false});
        Main.layoutManager.uiGroup.add_child(this.actor);
        const chrome = [this.grip, this.corner].map(handle => this._addHandle(handle));
        this._chrome = chrome.every(Boolean);
        this._wire(this.grip, 'move');
        this._wire(this.corner, 'size');
    }

    destroy() {
        if (this._hideId)
            GLib.source_remove(this._hideId);
        this._hideId = 0;
        this._dragging?.grab?.dismiss();
        this._dragging = null;
        for (const handle of [this.grip, this.corner]) {
            if (this._chrome)
                Main.layoutManager.removeChrome(handle);
            handle.destroy();
        }
        this.actor.destroy();
    }

    // Shells before 48 take input only where chrome says so; later ones pick
    // any reactive actor, and refuse the parameter.
    _addHandle(handle) {
        try {
            Main.layoutManager.addChrome(handle, {affectsInputRegion: true});
            return true;
        } catch {
            if (!handle.get_parent())
                Main.layoutManager.uiGroup.add_child(handle);
            return false;
        }
    }

    get dragging() {
        return this._dragging !== null;
    }

    show(on) {
        this.actor.visible = on;
        if (!on)
            this._reveal(false);
    }

    /** Words and status, as `body` and the caption say. */
    set(caption, body) {
        this.caption = caption;
        this.body = body;
        const dot = DOT[caption.status] ?? DOT.starting;
        this.dot.style = `padding-right: 8px; color: ${dot}`;
        this.name.text = caption.name;
        if (body.kind === 'words') {
            this.words.clutter_text.set_markup(markupOf(body.stable, body.tail));
            this.actor.accessible_name = `${caption.name}: ${body.stable}${body.tail}`;
        } else {
            this.words.clutter_text.set_markup(esc(body.text));
            this.actor.accessible_name = `${caption.name}: ${body.text}`;
        }
    }

    /** Lay the box out for `geometry` at its place; returns its rect. */
    size({width, lines, geometry}) {
        const inner = width - 2 * PADDING_X;
        const shown = this.body?.kind === 'message' ? 1 : lines;
        const height = boxHeight({lines: shown, lineHeight: geometry.lineHeight,
            statusHeight: geometry.statusHeight, padding: PADDING_Y});
        this.status.set_position(PADDING_X, PADDING_Y);
        this.status.set_width(inner);
        this.view.set_position(PADDING_X, PADDING_Y + geometry.statusHeight);
        this.view.set_size(inner, shown * geometry.lineHeight);
        this.words.set_width(inner);
        const [, content] = this.words.get_preferred_height(inner);
        this.words.set_position(0, shown * geometry.lineHeight - content);
        this.actor.set_size(width, height);
        return {width, height};
    }

    moveTo(x, y) {
        this.rect = {x, y, width: this.actor.width, height: this.actor.height};
        this.actor.set_position(x, y);
        this.grip.set_position(
            Math.round(x + (this.rect.width - GRIP.width) / 2), y + 3);
        this.corner.set_position(x + this.rect.width - CORNER - 6, y + this.rect.height - CORNER - 6);
        const group = this.actor.get_parent();
        group?.set_child_above_sibling(this.actor, null);
        group?.set_child_above_sibling(this.grip, null);
        group?.set_child_above_sibling(this.corner, null);
    }

    pointerMoved(point) {
        if (!this.actor.visible)
            return;
        if (this._dragging || nearRect(this.rect, point, HOVER_SLACK)) {
            if (this._hideId) {
                GLib.source_remove(this._hideId);
                this._hideId = 0;
            }
            this._reveal(true);
        } else if (this.grip.visible && !this._hideId) {
            this._hideId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, HIDE_GRIP_MS, () => {
                this._hideId = 0;
                this._reveal(false);
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    _reveal(on) {
        this.grip.visible = on;
        this.corner.visible = on;
    }

    _wire(handle, kind) {
        handle.connect('button-press-event', (_actor, event) => {
            if (event.get_button() !== Clutter.BUTTON_PRIMARY)
                return Clutter.EVENT_PROPAGATE;
            const [x, y] = event.get_coords();
            this._dragging = {
                kind,
                from: {x, y},
                rect: {...this.rect},
                grab: global.stage.grab(handle),
            };
            return Clutter.EVENT_STOP;
        });
        handle.connect('motion-event', (_actor, event) => {
            if (!this._dragging)
                return Clutter.EVENT_PROPAGATE;
            const [x, y] = event.get_coords();
            this._overlay.dragged(this, this._dragging, {x, y});
            return Clutter.EVENT_STOP;
        });
        handle.connect('button-release-event', () => {
            if (!this._dragging)
                return Clutter.EVENT_PROPAGATE;
            this._dragging.grab?.dismiss();
            this._dragging = null;
            this._overlay.dropped(this);
            return Clutter.EVENT_STOP;
        });
    }
}

export class CaptionsOverlay {
    /**
     * @param {object} deps
     * @param {DictationProxy} deps.proxy - the shared daemon proxy.
     * @param {function(): number} deps.targetMonitor - the monitor a box with
     *   no remembered place appears on.
     * @param {function(): ?object} deps.getPillRect - the HUD pill's frame.
     * @param {function(): ?object} deps.getDraftRect - the draft bubble's.
     * @param {function(string): void} deps.announce - tell a screen reader.
     */
    constructor({proxy, targetMonitor, getPillRect = () => null, getDraftRect = () => null,
        announce = () => {}}) {
        this._proxy = proxy;
        this._targetMonitor = targetMonitor;
        this._getPillRect = getPillRect;
        this._getDraftRect = getDraftRect;
        this._announce = announce;
        this._boxes = new Map();
        this._layouts = {};
        this._quiet = new Map();
        this._captions = [];
        this._told = new Map();
        this._timer = 0;
        this._pointerTimer = 0;
        this._probe = null;
    }

    enable() {
        this._layouts = loadLayouts();
        // Drawn, but clear and off screen: a hidden actor has no style yet.
        const probe = style => new St.Label({text: 'Ag', style, opacity: 0, x: -5000, reactive: false});
        this._probe = probe(BODY_STYLE);
        this._statusProbe = probe(STATUS_STYLE);
        Main.layoutManager.uiGroup.add_child(this._probe);
        Main.layoutManager.uiGroup.add_child(this._statusProbe);
        Main.layoutManager.connectObject('monitors-changed', () => this.relayout(), this);
        Main.sessionMode.connectObject('updated', () => this.relayout(), this);
        this._proxy.whenReady(() => {
            if (!this._probe)
                return;
            this._proxy.proxy.connectObject('g-properties-changed',
                () => this._reflect(), this);
            this._reflect();
        });
    }

    disable() {
        this._proxy.proxy?.disconnectObject(this);
        Main.layoutManager.disconnectObject(this);
        Main.sessionMode.disconnectObject(this);
        if (this._pointerTimer)
            GLib.source_remove(this._pointerTimer);
        this._pointerTimer = 0;
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        for (const box of this._boxes.values())
            box.destroy();
        this._boxes.clear();
        this._probe?.destroy();
        this._statusProbe?.destroy();
        this._probe = null;
        this._statusProbe = null;
    }

    _property(name) {
        return this._proxy.proxy?.get_cached_property(name)?.unpack();
    }

    _geometry() {
        // The probes track text scaling: their style is resolved afresh.
        return {
            lineHeight: Math.ceil(this._probe.get_preferred_height(-1)[1]),
            statusHeight: Math.ceil(this._statusProbe.get_preferred_height(-1)[1]) + 6,
        };
    }

    _monitor(index) {
        const monitors = Main.layoutManager.monitors;
        const m = monitors[index] ?? monitors[Main.layoutManager.primaryIndex];
        return {x: m.x, y: m.y, width: m.width, height: m.height};
    }

    _reflect() {
        if (!this._probe)
            return;
        const shown = this._property('CaptionsShown') === true;
        const captions = shown ? parseCaptions(this._property('Captions') ?? '') : [];
        this._captions = captions;
        const now = GLib.get_monotonic_time() / 1000;
        this._quiet = trackQuiet(this._quiet, captions, now);

        const ids = new Set(captions.map(c => c.id));
        for (const [id, box] of this._boxes) {
            if (!ids.has(id)) {
                box.destroy();
                this._boxes.delete(id);
                this._told.delete(id);
            }
        }
        for (const c of captions) {
            if (!this._boxes.has(c.id))
                this._boxes.set(c.id, new CaptionBox(c.id, this));
        }
        this._bindPointer();
        this._speak(captions);
        this.relayout();
        this._armTimer(now);
    }

    // Words stay a while after a pause; wake when the earliest is stale.
    _armTimer(now) {
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        const due = [...this._quiet.values()].map(since => since + 5000 - now).filter(ms => ms > 0);
        if (!due.length)
            return;
        this._timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, Math.ceil(Math.min(...due)) + 20, () => {
            this._timer = 0;
            this.relayout();
            this._armTimer(GLib.get_monotonic_time() / 1000);
            return GLib.SOURCE_REMOVE;
        });
    }

    // Polled: a stage event filter sees no pointer motion once a focused
    // client is under it.
    _bindPointer() {
        if (!this._boxes.size) {
            if (this._pointerTimer)
                GLib.source_remove(this._pointerTimer);
            this._pointerTimer = 0;
            return;
        }
        if (this._pointerTimer)
            return;
        this._pointerTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, POINTER_POLL_MS, () => {
            const [x, y] = global.get_pointer();
            for (const box of this._boxes.values())
                box.pointerMoved({x, y});
            return GLib.SOURCE_CONTINUE;
        });
    }

    _speak(captions) {
        const on = this._property('CaptionsAnnounce') === true;
        for (const c of captions) {
            const [stable] = splitStable(c.text, c.stable);
            // Told from what a setup holds when it first shows, or when the
            // switch turns on: old words are not news.
            const from = on ? this._told.get(c.id) ?? stable.length : stable.length;
            const {sentences, upTo} = finishedSentences(stable, from);
            this._told.set(c.id, upTo);
            for (const s of sentences)
                this._announce(s);
        }
    }

    /** Lay every box out again; the work of each change of words, monitor or size. */
    relayout() {
        if (!this._probe)
            return;
        // What is said on the computer is not for the lock screen.
        if (Main.sessionMode.isLocked) {
            for (const box of this._boxes.values())
                box.show(false);
            return;
        }
        const now = GLib.get_monotonic_time() / 1000;
        const geometry = this._geometry();
        const placed = [];
        const defaults = [];
        for (const c of this._captions) {
            const box = this._boxes.get(c.id);
            if (!box)
                continue;
            if (box.dragging) {
                placed.push(box);
                continue;
            }
            box.set(c, bodyOf(c, this._quiet.get(c.id), now));
            const layout = this._layouts[c.id];
            const monitor = this._monitor(layout ? layout.monitor : this._targetMonitor());
            const width = Math.round(clampWidth(layout?.width ?? DEFAULT_WIDTH) * monitor.width);
            box.settings = {width: clampWidth(layout?.width ?? DEFAULT_WIDTH), lines: layout?.lines ?? DEFAULT_LINES};
            const size = box.size({width, lines: box.settings.lines, geometry});
            if (layout) {
                const at = placeBox({layout, size, monitor});
                box.moveTo(at.x, at.y);
            } else {
                defaults.push({box, size, monitor});
            }
            placed.push(box);
        }
        if (defaults.length) {
            const monitor = defaults[0].monitor;
            const work = this._workArea(monitor);
            const spots = stackDefault({
                sizes: defaults.map(d => d.size),
                workArea: work,
                avoidTop: this._avoidTop(work),
            });
            defaults.forEach((d, i) => d.box.moveTo(spots[i].x, spots[i].y));
        }
        for (const box of placed)
            box.show(true);
        for (const box of this._boxes.values()) {
            if (!placed.includes(box))
                box.show(false);
        }
    }

    _workArea(monitor) {
        const monitors = Main.layoutManager.monitors;
        const index = monitors.findIndex(m => m.x === monitor.x && m.y === monitor.y);
        const r = Main.layoutManager.getWorkAreaForMonitor(Math.max(0, index));
        return {x: r.x, y: r.y, width: r.width, height: r.height};
    }

    // The HUD pill and the draft bubble above it: default boxes clear both.
    _avoidTop(work) {
        const tops = [work.y + work.height - FALLBACK_BOTTOM];
        for (const rect of [this._getPillRect(), this._getDraftRect()]) {
            if (rect)
                tops.push(rect.y);
        }
        return Math.min(...tops);
    }

    /** A handle of `box` is being dragged to `pointer`. */
    dragged(box, drag, pointer) {
        if (drag.kind === 'move') {
            const monitor = this._monitorAt(pointer);
            const rect = {
                ...drag.rect,
                x: drag.rect.x + pointer.x - drag.from.x,
                y: drag.rect.y + pointer.y - drag.from.y,
            };
            const at = placeBox({layout: layoutFromRect({rect, monitor}), size: rect, monitor});
            box.moveTo(at.x, at.y);
            return;
        }
        const geometry = this._geometry();
        const grown = resizedBox({
            rect: drag.rect, pointer, monitor: this._monitor(this._monitorIndexAt(drag.rect)),
            lineHeight: geometry.lineHeight, statusHeight: geometry.statusHeight, padding: PADDING_Y,
        });
        box.size({width: grown.width, lines: grown.lines, geometry});
        box.moveTo(grown.x, grown.y);
        box.settings = {
            width: clampWidth(grown.width / this._monitor(this._monitorIndexAt(drag.rect)).width),
            lines: grown.lines,
        };
    }

    /** `box` was let go: remember its place and size. */
    dropped(box) {
        const index = this._monitorIndexAt(box.rect);
        this._layouts[box.id] = {
            monitor: index,
            ...layoutFromRect({rect: box.rect, monitor: this._monitor(index)}),
            ...box.settings,
        };
        saveLayouts(this._layouts);
        this.relayout();
    }

    _monitorIndexAt(rect) {
        const cx = rect.x + rect.width / 2;
        const cy = rect.y + rect.height / 2;
        const found = Main.layoutManager.monitors.findIndex(
            m => cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height);
        return found >= 0 ? found : Main.layoutManager.primaryIndex;
    }

    _monitorAt(point) {
        return this._monitor(this._monitorIndexAt({x: point.x, y: point.y, width: 0, height: 0}));
    }
}
