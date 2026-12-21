// captionsOverlay.js - live captions drawn by the shell, above every window.
//
// The daemon publishes what each switched-on captions setup hears as the
// `Captions` property, only for the setups that are switched on. One box
// per setup, each its own place and size. A window cannot stay above a
// fullscreen one on Wayland; shell chrome can.

import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {
    DEFAULT_LINES, DEFAULT_WIDTH, applyLiveSpeakerRename, bodyOf, boxHeight, clampWidth,
    layoutFromRect, markupOf, markupOfPast, markupOfWithSpeakers, nearRect, parseCaptions,
    parsePast, scrolledTo,
    placeBox, plainWithSpeakers, resizedBox, shareStrip, speakerLabel,
    speakersInTurns, linesForMessage, linesThatFit, stackDefault, titleOf, trackPresence, fadeDue,
    withFarewell, FAREWELL_MS, controlsShown,
} from './captionsPlace.js';
import {loadLayouts, saveLayouts} from './captionsStore.js';
import {ENGLISH, parseLabels, parseLook, stylesOf} from './captionsLook.js';
import {FALLBACK_BOTTOM} from './draftPlace.js';
import {holdUnredirect} from './mutterCompat.js';

const PADDING_X = 20;
const PADDING_Y = 14;
const HOVER_SLACK = 12;
const LINGER_MS = 1000;
const POLL_MS = 100;
const FADE_MS = 400;
const DIM = 115;
// How far the halo glows past its letters (captionsLook.js).
const GLOW = 4;
const CORNER = 26;
const CLOSE = 28;
// The strip above a box: its inset, between its parts, and the least title.
const STRIP_START = 10;
const CHIP_GAP = 6;
const MIN_PILL = 60;

const LAYOUT_FILE = GLib.build_filenamev(
    [GLib.get_user_config_dir(), 'myna-shell', 'captions-layout.json']);

function esc(text) {
    return GLib.markup_escape_text(text, -1);
}

class CaptionBox {
    constructor(id, overlay, styles) {
        this.id = id;
        this._overlay = overlay;
        this.styles = styles;
        this.caption = null;
        this.body = null;
        this.settings = {width: DEFAULT_WIDTH, lines: DEFAULT_LINES};
        this.rect = {x: 0, y: 0, width: 0, height: 0};
        this.strip = 0;
        this._dragging = null;
        this._revealed = false;
        this._farewell = false;
        this._pollId = 0;
        this._relayoutId = 0;
        this._lastNear = 0;
        // Session-only in-memory speaker renames; dropped on destroy, never written to disk.
        this._speakerNames = new Map();
        this._chipKey = null;
        this._renamePopup = null;
        this._prevFocus = null;
        // Scrolled up: the words stand still and older ones are above them.
        this._past = null;
        this._room = 0;
        this._content = 0;
        this._line = 1;

        this.actor = new St.Widget({
            style: styles.box,
            layout_manager: new Clutter.FixedLayout(),
            reactive: false,
            can_focus: false,
            visible: false,
            clip_to_allocation: true,
            accessible_role: Atk.Role.LABEL,
        });
        this.view = new St.Widget({
            layout_manager: new Clutter.FixedLayout(),
            clip_to_allocation: true,
            reactive: false,
        });
        // Under the words, in the shadow's colour: a second glow thickens the
        // outline that keeps them readable when the box is faint.
        this.halo = new St.Label({style: styles.halo ?? styles.body, reactive: false,
            visible: !!styles.halo, accessible_role: Atk.Role.REDUNDANT_OBJECT});
        this.words = new St.Label({style: styles.body, reactive: false});
        for (const label of [this.halo, this.words]) {
            const text = label.clutter_text;
            text.line_wrap = true;
            text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
            text.ellipsize = Pango.EllipsizeMode.NONE;
        }
        const text = this.words.clutter_text;
        text.use_markup = true;
        this.halo.clutter_text.use_markup = true;
        this.view.add_child(this.halo);
        this.view.add_child(this.words);
        this.actor.add_child(this.view);
        // A step's notice stays above the words, which scroll.
        this.note = new St.Label({style: styles.note, reactive: false, visible: false});
        this.note.clutter_text.line_wrap = true;
        this.note.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        this.note.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        this.actor.add_child(this.note);
        this.noteHeight = 0;

        // The pill above the box is the title and the drag handle, always
        // drawn, its title always readable and its drag icon dim until the pointer is near; the close button and the
        // resize corner appear with it.
        this.pill = new St.BoxLayout({style: styles.pill, reactive: true, visible: false,
            can_focus: false});
        this.grab = new St.Icon({icon_name: 'list-drag-handle-symbolic', icon_size: 14, opacity: DIM});
        this.pill.add_child(this.grab);
        this.title = new St.Label({y_align: Clutter.ActorAlign.CENTER});
        this.title.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this.pill.add_child(this.title);
        // Clickable speaker chips beside the pill: reactive buttons while the
        // rest of the caption box stays click-through.
        this.chipBar = new St.BoxLayout({reactive: false, visible: false, can_focus: false,
            style: `spacing: ${CHIP_GAP}px;`});
        // The speakers the strip has no room for, listed while this is open.
        this.drawer = new St.Widget({reactive: false, visible: false, can_focus: false,
            layout_manager: new Clutter.BoxLayout({orientation: Clutter.Orientation.VERTICAL, spacing: CHIP_GAP})});
        this._speakers = [];
        this._speakersWidth = 0;
        // Always drawn and always clickable, beside the pill and not in it (a
        // press on the pill starts a drag): a box that shows one word and goes
        // leaves no time to hunt for a control.
        this.turnOff = new St.Button({style: styles.turnOff, visible: false, reactive: true, can_focus: true,
            track_hover: true, label: ENGLISH.turnOff, accessible_name: ENGLISH.turnOff});
        this.turnOff.connectObject('clicked', () => this._overlay.turnOff(this), this);
        this.turnOff.connectObject('notify::has-key-focus', () => this._overlay.relayout(), this);
        this._folded = false;
        this.close = new St.Button({style: styles.close, reactive: true, visible: false,
            can_focus: false, width: CLOSE, height: CLOSE,
            child: new St.Icon({icon_name: 'window-close-symbolic', icon_size: 16})});
        this.close.connectObject('clicked', () => this._overlay.close(this), this);
        this.close.accessible_name = ENGLISH.hideTip;
        this.corner = new St.Widget({layout_manager: new Clutter.FixedLayout(), reactive: true,
            visible: false, width: CORNER, height: CORNER, can_focus: false});
        this._bars = [];
        const bar = (x, y, width, height) => {
            const widget = new St.Widget({style: styles.bar, x, y, width, height});
            this._bars.push(widget);
            this.corner.add_child(widget);
        };
        bar(CORNER - 7, CORNER - 22, 3, 18);
        bar(CORNER - 22, CORNER - 7, 18, 3);

        // Over the words while the box is revealed, to take the wheel: the
        // box itself lets every event through to what is under it.
        this.pane = new St.Widget({reactive: true, visible: false, can_focus: false});
        // In the strip with the title, so it never covers a word.
        this.latest = new St.Button({style: `${styles.pill}; padding: 3px 8px`, reactive: true, visible: false,
            can_focus: false, accessible_name: 'Latest captions',
            child: new St.Icon({icon_name: 'go-bottom-symbolic', icon_size: 14})});
        this.latest.connectObject('clicked', () => this._backToLatest(), this);

        Main.layoutManager.uiGroup.add_child(this.actor);
        const chrome = this._handles().map(handle => this._addHandle(handle));
        this._chrome = chrome.every(Boolean);
        this.pill.connectObject('enter-event', () => {
            this._reveal(true);
            return Clutter.EVENT_PROPAGATE;
        }, this);
        for (const handle of this._handles())
            handle.connectObject('scroll-event', (_actor, event) => this._wheel(event), this);
        this._wire(this.pill, 'move');
        this._wire(this.corner, 'size');
    }

    destroy() {
        if (this._pollId)
            GLib.source_remove(this._pollId);
        this._pollId = 0;
        if (this._relayoutId)
            GLib.source_remove(this._relayoutId);
        this._relayoutId = 0;
        this._dragging?.grab?.dismiss();
        this._dragging = null;
        this._closeRenamePopup(false);
        this._speakerNames.clear();
        this._leavePast();
        for (const handle of this._handles()) {
            handle.disconnectObject(this);
            if (this._chrome)
                Main.layoutManager.removeChrome(handle);
        }
        this.pane.destroy();
        this.pane = null;
        this.latest.destroy();
        this.latest = null;
        this.chipBar.destroy();
        this.chipBar = null;
        this.drawer.destroy();
        this.drawer = null;
        for (const bar of this._bars)
            bar.destroy();
        this._bars = [];
        this.halo.destroy();
        this.halo = null;
        this.words.destroy();
        this.words = null;
        this.view.destroy();
        this.view = null;
        this.note.destroy();
        this.note = null;
        this.grab.destroy();
        this.grab = null;
        this.title.destroy();
        this.title = null;
        this.turnOff.destroy();
        this.turnOff = null;
        this.pill.destroy();
        this.pill = null;
        this.close.destroy();
        this.close = null;
        this.corner.destroy();
        this.corner = null;
        this.actor.destroy();
        this.actor = null;
    }

    /** What takes the pointer, from the bottom up. */
    /** Say the controls' words in `labels`. */
    setLabels(labels) {
        this.turnOff.label = labels.turnOff;
        this.turnOff.accessible_name = labels.turnOff;
        this.turnOff.accessible_description = labels.turnOffTip;
        this.close.accessible_name = labels.hideTip;
    }

    /** While the box says its captions are off there is nothing left to press. */
    setFarewell(on) {
        this._farewell = on;
        this.turnOff.visible = !on && this.actor.visible;
        if (on)
            this.close.visible = false;
    }

    /** The pointer is near, or Turn Off has the keyboard: the box stays. */
    get held() {
        return this._revealed || this.turnOff?.has_key_focus();
    }

    _handles() {
        return [this.pane, this.pill, this.turnOff, this.chipBar, this.close, this.corner, this.latest, this.drawer];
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

    get scrolled() {
        return this._past !== null;
    }

    _wheel(event) {
        if (event.is_pointer_emulated?.())
            return Clutter.EVENT_STOP;
        const lines = {
            [Clutter.ScrollDirection.UP]: 1,
            [Clutter.ScrollDirection.DOWN]: -1,
            [Clutter.ScrollDirection.SMOOTH]: -event.get_scroll_delta()[1],
        }[event.get_scroll_direction()] ?? 0;
        this.scroll(lines * this._line);
        return Clutter.EVENT_STOP;
    }

    /** Scroll the words by `by` pixels, up when positive. */
    scroll(by) {
        if (!this._past) {
            const more = this.caption?.past > 0 || this._content > this._room;
            if (by <= 0 || this.body?.kind !== 'words' || !more)
                return;
            this._past = {offset: 0, pages: [], before: this.caption?.past ?? 0, asking: false};
            this.latest.visible = true;
        }
        const past = this._past;
        const content = () => past.pages.reduce((sum, page) => sum + page.height, this._content);
        past.offset = scrolledTo({offset: past.offset, by, content: content(), room: this._room});
        if (by < 0 && past.offset === 0) {
            this._backToLatest();
            return;
        }
        this._placeWords();
        // A box's height ahead, so the next turn of the wheel finds words.
        if (past.before > 0 && !past.asking && content() - this._room - past.offset < this._room) {
            past.asking = true;
            this._overlay.past(this.id, past.before, page => {
                if (this._past !== past)
                    return;
                past.asking = false;
                past.before = page.before;
                if (page.said.length)
                    past.pages.push(this._page(page.said));
                this.scroll(0);
            });
        }
    }

    _page(said) {
        const markup = markupOfPast(said, this._speakerNames);
        const inner = this.view.width;
        const label = style => {
            const made = new St.Label({style, reactive: false});
            made.clutter_text.line_wrap = true;
            made.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
            made.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
            made.clutter_text.set_markup(markup);
            this.view.add_child(made);
            made.set_width(inner);
            return made;
        };
        const labels = this.styles.halo ? [label(this.styles.halo)] : [];
        labels.push(label(this.styles.body));
        return {labels, height: labels[0].get_preferred_height(inner)[1]};
    }

    // The words, and the pages above them, where the scrolling puts them.
    _placeWords() {
        let y = this._room - this._content + (this._past?.offset ?? 0);
        this.words.set_position(0, y);
        this.halo.set_position(0, y);
        for (const page of this._past?.pages ?? []) {
            y -= page.height;
            for (const label of page.labels) {
                label.set_position(0, y);
                label.visible = y < this._room && y + page.height > 0;
            }
        }
    }

    _leavePast() {
        if (!this._past)
            return;
        for (const page of this._past.pages)
            page.labels.forEach(label => label.destroy());
        this._past = null;
        this.latest.visible = false;
        this._placeWords();
    }

    _backToLatest() {
        this._leavePast();
        this._overlay.relayout();
    }

    show(on, fade = false) {
        // The chips are chrome of their own beside the pill, not its children:
        // they go with the box, or they stay on the screen after it.
        const parts = [this.actor, this.pill, this.chipBar, this.turnOff];
        for (const part of parts)
            part.remove_all_transitions();
        if (on) {
            const shown = controlsShown({farewell: this._farewell, revealed: this._revealed,
                chips: this.chipBar.get_n_children()});
            for (const part of parts) {
                part.opacity = 255;
                part.visible = part === this.chipBar ? shown.chipBar : part !== this.turnOff || shown.turnOff;
            }
            return;
        }
        this._reveal(false);
        this._leavePast();
        this._closeRenamePopup(false);
        this.drawer.visible = false;
        if (!fade || !this.actor.visible) {
            for (const part of parts)
                part.visible = false;
            return;
        }
        for (const part of parts) {
            part.ease({opacity: 0, duration: FADE_MS, mode: Clutter.AnimationMode.EASE_OUT_QUAD,
                onComplete: () => {
                    part.visible = false;
                    part.opacity = 255;
                }});
        }
    }

    /** Draw in `styles`: the look the user gave, or the one the overlay always had. */
    restyle(styles) {
        this._leavePast();
        this.styles = styles;
        this.latest.style = `${styles.pill}; padding: 3px 8px`;
        this.actor.style = styles.box;
        this.words.style = styles.body;
        this.halo.style = styles.halo ?? styles.body;
        this.halo.visible = !!styles.halo;
        this.note.style = styles.note;
        this.pill.style = styles.pill;
        this.close.style = styles.close;
        this.turnOff.style = styles.turnOff;
        for (const bar of this._bars)
            bar.style = styles.bar;
        if (this.caption && this.body)
            this.set(this.caption, this.body);
    }

    /**
     * Put `markup` in `label`. St keeps a label's text shadow as a picture of
     * the text it had when the label last changed size, and drops it only
     * when St's own `text` setter changes the text: set through the
     * ClutterText alone, the old words stay drawn under the new.
     */
    _setMarkup(label, markup) {
        label.text = '';
        label.clutter_text.set_markup(markup);
    }

    /** Title and words, as `body` and the caption say. */
    set(caption, body) {
        this.caption = caption;
        this.body = body;
        const title = titleOf(caption);
        this.title.text = title;
        if (body.kind === 'words') {
            const said = body.notice ?? '';
            this.note.text = said;
            this.note.visible = !!said;
            const turns = caption.turns ?? [];
            this._setMarkup(
                this.words,
                turns.length
                    ? markupOfWithSpeakers(body.stable, body.tail, turns, this._speakerNames, this.styles.guess)
                    : markupOf(body.stable, body.tail, this.styles.guess)
            );
            const plain = turns.length
                ? plainWithSpeakers(body.stable, body.tail, turns, this._speakerNames)
                : body.stable + body.tail;
            // The same markup as the words: a bold label is wider than a plain
            // one, and would leave the halo beside them.
            this._setMarkup(this.halo,
                markupOfWithSpeakers(body.stable, body.tail, turns, this._speakerNames, null));
            this.actor.accessible_name = `${title}: ${said ? `${said}\n` : ''}${plain}`;
            this._speakers = speakersInTurns(turns);
        } else {
            this.note.visible = false;
            this._setMarkup(this.words, esc(body.text));
            this._setMarkup(this.halo, esc(body.text));
            this.actor.accessible_name = `${title}: ${body.text}`;
            this._speakers = [];
        }
    }

    /** The title and the speakers, in the strip above a box `width` wide. */
    _shareStrip(width) {
        const natural = actor => Math.ceil(actor.get_preferred_width(-1)[1]);
        // The way back to the newest words is at its end.
        const room = width - STRIP_START - natural(this.latest) - STRIP_START - CHIP_GAP -
            natural(this.turnOff) - CHIP_GAP;
        this.pill.set_width(-1);
        const title = natural(this.pill);
        // Measured side by side only when they change: an open drawer or
        // rename stays through the many times the words do.
        const key = [this.actor.visible, this.styles.pill,
            ...this._speakers.map(id => `${id}:${speakerLabel(id, this._speakerNames)}`)].join('|');
        if (key !== this._chipKey) {
            this._chipKey = key;
            this._fillSpeakers(false);
            this._speakersWidth = this._speakers.length ? natural(this.chipBar) : 0;
        }
        const strip = {room, title, count: this._speakers.length, speakers: this._speakersWidth, gap: CHIP_GAP};
        const {folded} = shareStrip({...strip, button: 0});
        if (folded !== this._folded)
            this._fillSpeakers(folded);
        const share = shareStrip({...strip, button: folded ? natural(this.chipBar) : 0});
        this.pill.set_width(Math.max(share.title, MIN_PILL));
        this.chipBar.visible = this.actor.visible && this._speakers.length > 0;
    }

    _fillSpeakers(folded) {
        this._folded = folded;
        this.chipBar.destroy_all_children();
        this.drawer.destroy_all_children();
        const into = folded ? this.drawer : this.chipBar;
        for (const id of this._speakers) {
            const label = speakerLabel(id, this._speakerNames);
            const chip = this._chip(label, `Rename ${label}`);
            chip.connect('clicked', () => this._openRenamePopup(id, chip));
            into.add_child(chip);
        }
        if (folded) {
            const said = `${this._speakers.length} speakers`;
            const button = this._chip(said, said);
            button.connect('clicked', () => {
                this._closeRenamePopup(false);
                this.drawer.visible = !this.drawer.visible;
                this._placeDrawer();
            });
            this.chipBar.add_child(button);
        }
    }

    _chip(label, name) {
        return new St.Button({
            label,
            reactive: true,
            can_focus: true,
            x_align: Clutter.ActorAlign.START,
            accessible_role: Atk.Role.PUSH_BUTTON,
            accessible_name: name,
            style: `${this.styles.pill}; padding: 3px 8px`,
        });
    }

    // Above its button, or over the words when the screen ends there.
    _placeDrawer() {
        if (this.drawer.get_n_children() === 0)
            this.drawer.visible = false;
        if (!this.drawer.visible)
            return;
        const [x, top] = this.chipBar.get_position();
        const height = this.drawer.get_preferred_height(-1)[1];
        const above = top - CHIP_GAP - height;
        this.drawer.set_position(x, above >= this._top ? above : top + this.strip);
    }

    _openRenamePopup(speakerId, chip) {
        this._closeRenamePopup(false);
        this._prevFocus = global.stage.get_key_focus();
        const entry = new St.Entry({
            text: this._speakerNames.get(speakerId) ?? '',
            hint_text: `Speaker ${speakerId}`,
            can_focus: true,
            reactive: true,
            style: `${this.styles.pill}; min-width: 140px; padding: 4px 8px`,
            accessible_name: `Name for Speaker ${speakerId}`,
        });
        Main.layoutManager.addChrome(entry);
        const [x, y] = chip.get_transformed_position();
        // Above a name in the strip; in the list, where the name is.
        const listed = chip.get_parent() === this.drawer;
        if (listed) {
            // The entry is not quite opaque, and the list may be rebuilt under it.
            let under = chip;
            under.opacity = 0;
            chip.connect('destroy', () => (under = null));
            entry.connect('destroy', () => under?.set_opacity(255));
        }
        const height = entry.get_preferred_height(-1)[1];
        const above = y - CHIP_GAP - height;
        entry.set_position(x, listed ? y : above >= this._top ? above : y + this.strip);
        this._renamePopup = entry;
        entry.clutter_text.connect('activate', () => {
            applyLiveSpeakerRename(this._speakerNames, speakerId, entry.text);
            this._closeRenamePopup(true);
            this._leavePast();
            if (this.caption && this.body)
                this.set(this.caption, this.body);
            this._overlay.relayout();
        });
        entry.clutter_text.connect('key-press-event', (_actor, event) => {
            if (event.get_key_symbol() === Clutter.KEY_Escape) {
                this._closeRenamePopup(true);
                return Clutter.EVENT_STOP;
            }
            return Clutter.EVENT_PROPAGATE;
        });
        entry.grab_key_focus();
    }

    _closeRenamePopup(restoreFocus) {
        if (!this._renamePopup)
            return;
        Main.layoutManager.removeChrome(this._renamePopup);
        this._renamePopup.destroy();
        this._renamePopup = null;
        if (restoreFocus && this._prevFocus) {
            try {
                this._prevFocus.grab_key_focus();
            } catch {
                // Previous actor may have been destroyed.
            }
        }
        this._prevFocus = null;
    }

    /** Lay the box out for `geometry`; returns its size. A message shows whole. */
    size({width, lines, geometry, monitor}) {
        this._leavePast();
        const inner = width - 2 * PADDING_X;
        this.words.set_width(inner);
        this.halo.set_width(inner);
        const [, content] = this.words.get_preferred_height(inner);
        this.note.set_width(inner);
        this.noteHeight = this.note.visible ? Math.ceil(this.note.get_preferred_height(inner)[1]) : 0;
        const wanted = this.body?.kind === 'message'
            ? linesForMessage(content, geometry.lineHeight) : lines;
        // Remembered from a taller monitor or smaller text, it may not fit.
        const shown = Math.min(wanted, linesThatFit({height: monitor.height, strip: geometry.strip,
            lineHeight: geometry.lineHeight, statusHeight: this.noteHeight, padding: PADDING_Y}));
        const height = boxHeight({lines: shown, lineHeight: geometry.lineHeight,
            statusHeight: this.noteHeight, padding: PADDING_Y});
        this.note.set_position(PADDING_X, PADDING_Y);
        // The glow of the line above the first one shown reaches into it.
        const room = shown * geometry.lineHeight;
        const spill = this.halo.visible && content > room ? GLOW : 0;
        this.view.set_position(PADDING_X, PADDING_Y + this.noteHeight + spill);
        this.view.set_size(inner, room - spill);
        this._room = room - spill;
        this._content = content;
        this._line = geometry.lineHeight;
        this._placeWords();
        this.actor.set_size(width, height);
        this.strip = geometry.strip;
        this._top = monitor.y;
        this._shareStrip(width);
        return {width, height};
    }

    moveTo(x, y) {
        this.rect = {x, y, width: this.actor.width, height: this.actor.height};
        this.actor.set_position(x, y);
        const lift = Math.max(0, Math.round((this.turnOff.height - this.pill.height) / 2));
        this.pill.set_position(x + 10, y - this.strip + lift);
        this.turnOff.set_position(x + STRIP_START + CHIP_GAP + this.pill.width, y - this.strip);
        this.chipBar.set_position(this.turnOff.x + this.turnOff.width + CHIP_GAP, y - this.strip + lift);
        this._placeDrawer();
        this.close.set_position(x + this.rect.width - CLOSE - 6, y + 6);
        this.corner.set_position(x + this.rect.width - CORNER - 4, y + this.rect.height - CORNER - 4);
        this.pane.set_position(x, y);
        this.pane.set_size(this.rect.width, this.rect.height);
        this.latest.set_position(x + this.rect.width - this.latest.get_preferred_width(-1)[1] - 10, y - this.strip);
        const group = this.actor.get_parent();
        group?.set_child_above_sibling(this.actor, null);
        for (const handle of [...this._handles(), this._renamePopup].filter(Boolean))
            group?.set_child_above_sibling(handle, null);
    }

    // Revealed from the pill; the poll runs only while it is, to see the
    // pointer go.
    _reveal(on) {
        if (on === this._revealed)
            return;
        this._revealed = on;
        this.close.visible = controlsShown({farewell: this._farewell, revealed: on, chips: 0}).close;
        this.corner.visible = on;
        this.pane.visible = on;
        this.grab.opacity = on ? 255 : DIM;
        if (on) {
            this._lastNear = GLib.get_monotonic_time() / 1000;
            this._pollId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, POLL_MS, () => this._poll());
        } else if (this._pollId) {
            GLib.source_remove(this._pollId);
            this._pollId = 0;
        }
        // A box held open for the pointer may be due to go now.
        if (!on && !this._relayoutId) {
            this._relayoutId = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                this._relayoutId = 0;
                this._overlay?.relayout();
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    _poll() {
        const [x, y] = global.get_pointer();
        const now = GLib.get_monotonic_time() / 1000;
        const area = {x: this.rect.x, y: this.rect.y - this.strip,
            width: this.rect.width, height: this.rect.height + this.strip};
        if (this._dragging || nearRect(area, {x, y}, HOVER_SLACK)) {
            this._lastNear = now;
            return GLib.SOURCE_CONTINUE;
        }
        if (now - this._lastNear < LINGER_MS)
            return GLib.SOURCE_CONTINUE;
        this._pollId = 0;
        this._reveal(false);
        return GLib.SOURCE_REMOVE;
    }

    _wire(handle, kind) {
        handle.connectObject(
        'button-press-event', (_actor, event) => {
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
        },
        'motion-event', (_actor, event) => {
            if (!this._dragging)
                return Clutter.EVENT_PROPAGATE;
            const [x, y] = event.get_coords();
            this._overlay.dragged(this, this._dragging, {x, y});
            return Clutter.EVENT_STOP;
        },
        'button-release-event', () => {
            if (!this._dragging)
                return Clutter.EVENT_PROPAGATE;
            this._dragging.grab?.dismiss();
            this._dragging = null;
            this._overlay.dropped(this);
            return Clutter.EVENT_STOP;
        }, this);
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
     */
    constructor({proxy, targetMonitor, getPillRect = () => null, getDraftRect = () => null}) {
        this._proxy = proxy;
        this._targetMonitor = targetMonitor;
        this._getPillRect = getPillRect;
        this._getDraftRect = getDraftRect;
        this._boxes = new Map();
        this._layouts = {};
        this._presence = new Map();
        this._fade = true;
        this._captions = [];
        this._timer = 0;
        this._closed = new Set();
        // The setups just turned off from their box: id -> when its farewell ends.
        this._off = new Map();
        this._seen = new Map();
        this._labels = parseLabels('');
        this._composited = false;
        this._probe = null;
        this._lookJson = '';
        this._styles = stylesOf(parseLook(''));
    }

    enable() {
        // Drawn, but clear and off screen: a hidden actor has no style yet.
        const probe = style => new St.Label({text: 'Ag', style, opacity: 0, x: -5000, reactive: false});
        this._probe = probe(this._styles.body);
        this._pillProbe = new St.Label({text: 'Ag', style: 'font-size: 13pt; font-weight: bold; padding: 4px 16px',
            opacity: 0, x: -5000, reactive: false});
        Main.layoutManager.uiGroup.add_child(this._probe);
        Main.layoutManager.uiGroup.add_child(this._pillProbe);
        Main.layoutManager.connectObject('monitors-changed', () => this.relayout(), this);
        Main.sessionMode.connectObject('updated', () => this.relayout(), this);
        this._cancellable = new Gio.Cancellable();
        loadLayouts(LAYOUT_FILE, this._cancellable).then(layouts => {
            if (!this._probe)
                return;
            this._layouts = layouts;
            this._proxy.whenReady(() => {
                if (!this._probe)
                    return;
                this._proxy.proxy.connectObject('g-properties-changed',
                    () => this._reflect(), this);
                this._reflect();
            });
        });
    }

    disable() {
        this._proxy.proxy?.disconnectObject(this);
        Main.layoutManager.disconnectObject(this);
        Main.sessionMode.disconnectObject(this);
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        this._cancellable?.cancel();
        this._cancellable = null;
        for (const box of this._boxes.values())
            box.destroy();
        this._boxes.clear();
        this._composite(false);
        this._probe?.destroy();
        this._pillProbe?.destroy();
        this._probe = null;
        this._pillProbe = null;
    }

    _property(name) {
        return this._proxy.proxy?.get_cached_property(name)?.unpack();
    }

    /** Ask the daemon for what the setup `id` said before `before`. */
    past(id, before, done) {
        this._proxy.proxy?.call('CaptionsPast', new GLib.Variant('(st)', [id, before]),
            Gio.DBusCallFlags.NO_AUTO_START, 2000, this._cancellable, (proxy, res) => {
                let json = '';
                try {
                    [json] = proxy.call_finish(res).deepUnpack();
                } catch (e) {
                    if (e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        return;
                    // A daemon from before it, or none: nothing further back.
                }
                done(parsePast(json));
            });
    }

    _geometry() {
        // The probes track text scaling: their style is resolved afresh.
        return {
            lineHeight: Math.ceil(this._probe.get_preferred_height(-1)[1]),
            statusHeight: 0,
            strip: Math.ceil(this._pillProbe.get_preferred_height(-1)[1]) + 2,
        };
    }

    _monitor(index) {
        const monitors = Main.layoutManager.monitors;
        const m = monitors[index] ?? monitors[Main.layoutManager.primaryIndex];
        return {x: m.x, y: m.y, width: m.width, height: m.height};
    }

    // The look the daemon publishes; boxes and the measuring probe follow it.
    _followLook() {
        const json = this._property('CaptionsLook') ?? '';
        if (json === this._lookJson)
            return;
        this._lookJson = json;
        const look = parseLook(json);
        this._fade = look.fade;
        this._labels = parseLabels(json);
        for (const box of this._boxes.values())
            box.setLabels(this._labels);
        this._styles = stylesOf(look);
        this._probe.style = this._styles.body;
        for (const box of this._boxes.values())
            box.restyle(this._styles);
    }

    _reflect() {
        if (!this._probe)
            return;
        this._followLook();
        // A setup without Captions on screen (only Read aloud, say) gets no box.
        const now = GLib.get_monotonic_time() / 1000;
        const listed = parseCaptions(this._property('Captions') ?? '').filter(c => c.overlay);
        const captions = withFarewell(listed, this._off, now, this._labels.offNotice, this._seen);
        this._captions = captions;
        // A closed box stays closed only while its setup is on.
        for (const id of this._closed) {
            if (!captions.some(c => c.id === id))
                this._closed.delete(id);
        }
        this._presence = trackPresence(this._presence, captions, now);

        const ids = new Set(captions.map(c => c.id));
        for (const [id, box] of this._boxes) {
            if (!ids.has(id)) {
                box.destroy();
                this._boxes.delete(id);
            }
        }
        for (const c of captions) {
            if (!this._boxes.has(c.id)) {
                const box = new CaptionBox(c.id, this, this._styles);
                box.setLabels(this._labels);
                this._boxes.set(c.id, box);
            }
        }
        this.relayout();
        this._armTimer(now);
    }

    // Words stay a while after a pause; wake when the earliest is due to fade.
    _armTimer(now) {
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        const farewell = [...this._off.values()].map(until => until - now).filter(ms => ms > 0);
        const due = [fadeDue(this._presence, now, this._fade), ...farewell]
            .filter(ms => ms !== null).reduce((a, b) => Math.min(a, b), Infinity);
        if (due === Infinity)
            return;
        this._timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, Math.ceil(due) + 20, () => {
            this._timer = 0;
            this._reflect();
            return GLib.SOURCE_REMOVE;
        });
    }

    /** Lay every box out again; the work of each change of words, monitor or size. */
    relayout() {
        this._composite(this._place() > 0);
    }

    // While a box shows, a fullscreen video must not be drawn over it.
    _composite(hold) {
        if (hold === this._composited)
            return;
        this._composited = hold;
        holdUnredirect({compositor: global.compositor, display: global.display, Meta}, hold);
    }

    _place() {
        if (!this._probe)
            return 0;
        // What is said on the computer is not for the lock screen.
        if (Main.sessionMode.isLocked) {
            for (const box of this._boxes.values())
                box.show(false);
            return 0;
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
            if (this._closed.has(c.id))
                continue;
            // Being read: it stays as it is until its reader is done.
            if (box.scrolled) {
                placed.push(box);
                continue;
            }
            // Held open, the box keeps what it said while the user reaches for Turn Off.
            const body = bodyOf(c, this._presence.get(c.id), now, this._fade) ??
                (box.held && box.actor.visible ? box.body : null);
            if (!body)
                continue;
            // Nothing hidden has its style yet: it would be measured wrong.
            if (!box.actor.visible)
                box.show(true);
            box.set(c, body);
            box.setFarewell(this._off.has(c.id));
            const layout = this._layouts[c.id];
            const monitor = this._monitor(layout ? layout.monitor : this._targetMonitor());
            const width = Math.round(clampWidth(layout?.width ?? DEFAULT_WIDTH) * monitor.width);
            box.settings = {width: clampWidth(layout?.width ?? DEFAULT_WIDTH), lines: layout?.lines ?? DEFAULT_LINES};
            const size = box.size({width, lines: box.settings.lines, geometry, monitor});
            if (layout) {
                const at = placeBox({layout, size, monitor});
                box.moveTo(at.x, Math.max(at.y, monitor.y + geometry.strip));
            } else {
                defaults.push({box, size, monitor});
            }
            placed.push(box);
        }
        if (defaults.length) {
            const monitor = defaults[0].monitor;
            const work = this._workArea(monitor);
            // Each box brings the strip of its pill above it.
            const spots = stackDefault({
                sizes: defaults.map(d => ({...d.size, height: d.size.height + geometry.strip})),
                workArea: work,
                avoidTop: this._avoidTop(work),
            });
            defaults.forEach((d, i) => d.box.moveTo(spots[i].x, spots[i].y + geometry.strip));
        }
        for (const box of placed)
            box.show(true);
        for (const box of this._boxes.values()) {
            if (!placed.includes(box))
                box.show(false, true);
        }
        return placed.length;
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
            box.moveTo(at.x, Math.max(at.y, monitor.y + box.strip));
            return;
        }
        const geometry = this._geometry();
        const monitor = this._monitor(this._monitorIndexAt(drag.rect));
        const grown = resizedBox({
            rect: drag.rect, pointer, monitor, strip: geometry.strip,
            lineHeight: geometry.lineHeight, statusHeight: box.noteHeight, padding: PADDING_Y,
        });
        box.size({width: grown.width, lines: grown.lines, geometry, monitor});
        box.moveTo(grown.x, grown.y);
        box.settings = {
            width: clampWidth(grown.width / monitor.width),
            lines: grown.lines,
        };
    }

    /**
     * Turn Off on `box`: switch its setup off, the switch Settings shows, which
     * the daemon alone can write, and say so in the box before it goes.
     */
    turnOff(box) {
        const id = box.id;
        this._seen.set(id, this._captions.find(c => c.id === id) ?? {});
        this._off.set(id, GLib.get_monotonic_time() / 1000 + FAREWELL_MS);
        this._proxy.proxy?.call('TurnOffCaptions', new GLib.Variant('(s)', [id]),
            Gio.DBusCallFlags.NO_AUTO_START, 2000, this._cancellable, (proxy, res) => {
                try {
                    proxy.call_finish(res);
                } catch (e) {
                    if (e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        return;
                    console.error(`myna-shell: cannot turn the captions off: ${e.message}`);
                    this._off.delete(id);
                    this._reflect();
                }
            });
        this._reflect();
    }

    /** The close button of `box`: it goes, its captions carry on, and it comes back with its setup. */
    close(box) {
        this._closed.add(box.id);
        box.show(false);
    }

    /** `box` was let go: remember its place and size. */
    dropped(box) {
        const index = this._monitorIndexAt(box.rect);
        this._layouts[box.id] = {
            monitor: index,
            ...layoutFromRect({rect: box.rect, monitor: this._monitor(index)}),
            ...box.settings,
        };
        saveLayouts(LAYOUT_FILE, this._layouts);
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
