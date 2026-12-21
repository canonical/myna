// captionsPlace.js - what the captions overlay says and where it sits.
// Pure (no gi imports), so it runs under plain gjs in test/.

/** Words stay this long after a source pauses, before the waiting message. */
export const PAUSE_KEEP_MS = 5000;

/** A step that cannot run is said this long, once, when its box is first drawn. */
export const NOTICE_MS = 7000;

export const MIN_LINES = 1;
/** The most lines a message takes; captions take what the monitor has room for. */
export const MAX_MESSAGE_LINES = 8;
export const DEFAULT_LINES = 2;
export const MIN_WIDTH = 0.2;
export const DEFAULT_WIDTH = 0.62;

/** Space between stacked boxes, and between a default box and what it clears. */
export const GAP = 12;

const GUESS = '#a9a9a9';
const QUIET = new Set(['waiting', 'failed']);

const clamp = (value, low, high) => Math.max(low, Math.min(value, high));

/** The captions the `Captions` property carries; none when unreadable. */
export function parseCaptions(json) {
    let wire;
    try {
        wire = JSON.parse(json);
    } catch {
        return [];
    }
    if (!Array.isArray(wire?.captions))
        return [];
    const text = value => typeof value === 'string' ? value : '';
    const parseTurns = raw => Array.isArray(raw)
        ? raw.filter(t => Number.isInteger(t?.speaker) && t.speaker > 0 &&
            Number.isInteger(t?.start) && Number.isInteger(t?.end) && t.end > t.start)
            .map(t => ({speaker: t.speaker, start: t.start, end: t.end}))
        : [];
    return wire.captions.filter(c => typeof c?.id === 'string').map(c => {
        const turns = parseTurns(c.turns);
        return {
            id: c.id,
            name: text(c.name),
            source: text(c.source),
            stream: text(c.stream),
            status: text(c.status) || 'starting',
            message: text(c.message),
            text: text(c.text),
            stable: Number.isInteger(c.stable) && c.stable > 0 ? c.stable : 0,
            notice: text(c.notice),
            // Absent from a daemon that does not say whether sound flows.
            playing: typeof c.playing === 'boolean' ? c.playing : null,
            // Absent from a daemon that does not say: it has Captions on screen.
            overlay: typeof c.overlay === 'boolean' ? c.overlay : true,
            ...(turns.length ? {turns} : {}),
            ...(Number.isInteger(c.past) && c.past > 0 ? {past: c.past} : {}),
        };
    });
}

/** What a box is called: the app and the stream, else the setup's name. */
export function titleOf(caption) {
    const named = [caption.source, caption.stream].map(p => p.trim()).filter(Boolean);
    return named.length ? named.join(' \u00b7 ') : caption.name;
}

/** The lines a message wraps to: all of them, up to the most. */
export function linesForMessage(contentHeight, lineHeight) {
    return clamp(Math.ceil(contentHeight / lineHeight), MIN_LINES, MAX_MESSAGE_LINES);
}

/** `text` cut where its first `bytes` UTF-8 bytes end: [settled, guess]. */
export function splitStable(text, bytes) {
    let used = 0;
    let at = 0;
    for (const ch of text) {
        const code = ch.codePointAt(0);
        const size = code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
        if (used + size > bytes)
            break;
        used += size;
        at += ch.length;
    }
    return [text.slice(0, at), text.slice(at)];
}

function escape(text) {
    return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

/** Pango markup: the settled words plain, the recogniser's guess in `guess`, grey by default. */
export function markupOf(stable, tail, guess = GUESS) {
    return escape(stable) + guessed(tail, guess);
}

// A null `guess` leaves the guess in the label's own colour.
function guessed(tail, guess) {
    if (!tail || guess === null)
        return escape(tail);
    return `<span foreground="${guess}">${escape(tail)}</span>`;
}

/** Display label for 1-based `speakerId`: session custom name or "Speaker N". */
export function speakerLabel(speakerId, names) {
    const custom = names?.get?.(speakerId)?.trim();
    return custom ? custom : `Speaker ${speakerId}`;
}

/** Update session-only in-memory speaker name map; empty reverts to "Speaker N". */
export function applyLiveSpeakerRename(names, speakerId, rawName) {
    const trimmed = typeof rawName === 'string' ? rawName.trim() : '';
    if (!trimmed)
        names.delete(speakerId);
    else
        names.set(speakerId, trimmed);
    return speakerLabel(speakerId, names);
}

/**
 * Distinct 1-based speaker ids present in `turns`, in order of first speech.
 */
export function speakersInTurns(turns) {
    if (!Array.isArray(turns) || turns.length === 0)
        return [];
    const seen = new Set();
    const out = [];
    for (const t of turns) {
        if (!seen.has(t.speaker)) {
            seen.add(t.speaker);
            out.push(t.speaker);
        }
    }
    return out;
}

/**
 * Render settled `stable` text with speaker chips (`Speaker N:` or custom name)
 * at each speaker change, plus unsettled `tail` in `guess` with NO speaker chip.
 * Falls back to `markupOf` when `turns` is empty. With a null `guess` it is
 * what the halo under the words draws: the same glyphs, bold labels included,
 * in the same places, all in one colour.
 */
export function markupOfWithSpeakers(stable, tail, turns, names, guess = GUESS) {
    if (!Array.isArray(turns) || turns.length === 0)
        return markupOf(stable, tail, guess);
    const enc = new TextEncoder();
    const dec = new TextDecoder();
    const bytes = enc.encode(stable);
    const lines = [];
    let cursor = 0;
    for (const t of turns) {
        const start = clamp(t.start, 0, bytes.length);
        const end = clamp(t.end, start, bytes.length);
        if (end <= start)
            continue;
        const segment = dec.decode(bytes.subarray(start, end)).trim();
        cursor = Math.max(cursor, end);
        if (!segment)
            continue;
        const label = escape(speakerLabel(t.speaker, names));
        lines.push(`<b>${label}:</b> ${escape(segment)}`);
    }
    if (cursor < bytes.length) {
        const rest = dec.decode(bytes.subarray(cursor)).trim();
        if (rest)
            lines.push(escape(rest));
    }
    let out = lines.join('\n');
    if (tail) {
        const sep = out && !/^\s/.test(tail) ? ' ' : '';
        out += sep + guessed(tail, guess);
    }
    return out;
}

/**
 * Plain-text speaker-labelled body for screen readers.
 */
export function plainWithSpeakers(stable, tail, turns, names) {
    if (!Array.isArray(turns) || turns.length === 0)
        return stable + tail;
    const enc = new TextEncoder();
    const dec = new TextDecoder();
    const bytes = enc.encode(stable);
    const lines = [];
    let cursor = 0;
    for (const t of turns) {
        const start = clamp(t.start, 0, bytes.length);
        const end = clamp(t.end, start, bytes.length);
        if (end <= start)
            continue;
        const segment = dec.decode(bytes.subarray(start, end)).trim();
        cursor = Math.max(cursor, end);
        if (!segment)
            continue;
        lines.push(`${speakerLabel(t.speaker, names)}: ${segment}`);
    }
    if (cursor < bytes.length) {
        const rest = dec.decode(bytes.subarray(cursor)).trim();
        if (rest)
            lines.push(rest);
    }
    let out = lines.join('\n');
    if (tail)
        out += (out && !/^\s/.test(tail) ? ' ' : '') + tail;
    return out;
}

/** A page of the daemon's `CaptionsPast`; anything unreadable is the end of it. */
export function parsePast(json) {
    let wire;
    try {
        wire = JSON.parse(json);
    } catch {
        wire = null;
    }
    const said = Array.isArray(wire?.said) ? wire.said : [];
    return {
        said: said.filter(s => typeof s?.text === 'string' && s.text)
            .map(s => ({text: s.text, speaker: Number.isInteger(s.speaker) ? s.speaker : null})),
        before: Number.isInteger(wire?.before) && wire.before > 0 ? wire.before : 0,
    };
}

/** Pango markup of a page of the past: a line for each speaker's words. */
export function markupOfPast(said, names) {
    return said.map(({text, speaker}) => speaker === null
        ? escape(text)
        : `<b>${escape(speakerLabel(speaker, names))}:</b> ${escape(text)}`).join('\n');
}

/**
 * How far up the words stand after scrolling by `by` pixels (up is more) in a
 * box `room` high with `content` pixels of words: 0 is the newest words.
 */
export function scrolledTo({offset, by, content, room}) {
    return clamp(offset + by, 0, Math.max(0, content - room));
}

/**
 * Where each setup's box stands: whether it has been drawn since sound last
 * began, and since when its source has been quiet. `previous` carried
 * forward, the setups that are gone dropped.
 */
export function trackPresence(previous, captions, now) {
    const next = new Map();
    for (const c of captions) {
        const before = previous.get(c.id);
        let entry;
        if (c.playing === null) {
            entry = {shown: true, quietSince: QUIET.has(c.status) ? before?.quietSince ?? now : null};
        } else if (c.playing) {
            entry = {shown: true, quietSince: null};
        } else {
            entry = {shown: before?.shown ?? false,
                quietSince: before?.shown ? before.quietSince ?? now : null};
        }
        // The notice's clock starts when a box that can show it first does.
        const kept = c.notice && before?.notice?.text === c.notice ? before.notice : null;
        entry.notice = c.notice ? {text: c.notice, since: kept?.since ?? (entry.shown && (c.playing !== false) ? now : null)} : null;
        next.set(c.id, entry);
    }
    return next;
}

/**
 * What a caption's box says, or null when it has no box: its words, or why
 * it has none. A box comes with sound, and only sound; once a source has
 * paused the last words stay five seconds (for ever without `fade`) and
 * nothing else is said.
 */
export function bodyOf(caption, presence, now, fade = true) {
    const words = caption.status !== 'unavailable' && caption.text !== '';
    const said = presence?.notice;
    const notice = said && said.since !== null && now - said.since < NOTICE_MS ? said.text : '';
    const body = () => {
        const [stable, tail] = splitStable(caption.text, caption.stable);
        return {kind: 'words', stable, tail, ...notice ? {notice} : {}};
    };
    if (caption.playing === null) {
        const stale = presence?.quietSince != null && now - presence.quietSince >= PAUSE_KEEP_MS;
        return words && !stale ? body() : {kind: 'message', text: caption.message};
    }
    if (caption.playing) {
        if (words)
            return body();
        const line = [notice, caption.message].filter(Boolean).join('\n');
        return line ? {kind: 'message', text: line} : null;
    }
    if (!presence?.shown || !words)
        return null;
    if (fade && presence.quietSince !== null && now - presence.quietSince >= PAUSE_KEEP_MS)
        return null;
    return body();
}

/** How long a box says its captions are off before it goes. */
export const FAREWELL_MS = 5000;

/**
 * `captions` with, for each setup in `off` (id -> when its farewell ends)
 * that is still being said, a box saying `notice` and nothing else, whether
 * the daemon still lists the setup or not, titled as it last was (`seen`: id
 * -> caption). The farewells that are over are dropped from `off`.
 */
export function withFarewell(captions, off, now, notice, seen = new Map()) {
    for (const [id, until] of off) {
        if (now >= until)
            off.delete(id);
    }
    const said = id => ({id, name: seen.get(id)?.name ?? id, source: seen.get(id)?.source ?? '',
        stream: seen.get(id)?.stream ?? '', status: 'listening', message: notice,
        text: '', stable: 0, notice: '', playing: true, overlay: true});
    const listed = captions.map(c => off.has(c.id) ? {...said(c.id), name: c.name, source: c.source, stream: c.stream} : c);
    const missing = [...off.keys()].filter(id => !captions.some(c => c.id === id)).map(said);
    return [...listed, ...missing];
}

/**
 * Which of a box's controls are drawn: Turn Off always, the close button
 * with the pointer near, the speaker chips when there are speakers; none
 * of the first two while the box says its captions are off.
 */
export function controlsShown({farewell, revealed, chips}) {
    return {turnOff: !farewell, close: revealed && !farewell, chipBar: chips > 0};
}

/** When the earliest box that is waiting to fade is due to, in ms from `now`; null if none. */
export function fadeDue(presences, now, fade = true) {
    const due = [];
    for (const p of presences.values()) {
        if (fade && p.shown && p.quietSince !== null)
            due.push(p.quietSince + PAUSE_KEEP_MS - now);
        if (p.notice && p.notice.since !== null)
            due.push(p.notice.since + NOTICE_MS - now);
    }
    const later = due.filter(ms => ms > 0);
    return later.length ? Math.min(...later) : null;
}

export function clampWidth(fraction) {
    return clamp(fraction, MIN_WIDTH, 1);
}

export function boxHeight({lines, lineHeight, statusHeight, padding}) {
    return lines * lineHeight + statusHeight + 2 * padding;
}

/** The least part of the strip above a box the title keeps beside the speakers. */
const TITLE_SHARE = 0.4;
/** More speakers than this are a row nobody reads. */
const MOST_SPEAKERS = 4;

/**
 * How the title and the speakers share the `room` above a box: the title is
 * shortened first, and speakers it still leaves no room for, or too many of
 * them, are `folded` into one button, `button` wide. There are `count` of them,
 * `speakers` wide side by side.
 */
export function shareStrip({room, title, count, speakers, button, gap}) {
    if (count === 0)
        return {folded: false, title: Math.min(title, room)};
    const least = Math.min(title, Math.floor(room * TITLE_SHARE));
    const folded = count > MOST_SPEAKERS || least + gap + speakers > room;
    const left = room - gap - (folded ? button : speakers);
    return {folded, title: Math.max(0, Math.min(title, left))};
}

/** The whole lines that fit `inner` pixels, as the nearest count. */
export function linesForHeight(inner, lineHeight) {
    return Math.max(MIN_LINES, Math.round(inner / lineHeight));
}

/** The most lines a box on a monitor `height` tall can show, its pill above it. */
export function linesThatFit({height, strip, lineHeight, statusHeight, padding}) {
    const room = height - strip - statusHeight - 2 * padding;
    return Math.max(MIN_LINES, Math.floor(room / lineHeight));
}

/** Where a box of `size` goes: its stored left edge and bottom edge, kept on `monitor`. */
export function placeBox({layout, size, monitor}) {
    const x = monitor.x + layout.fx * monitor.width;
    const bottom = monitor.y + layout.fb * monitor.height;
    return {
        x: Math.round(clamp(x, monitor.x, Math.max(monitor.x, monitor.x + monitor.width - size.width))),
        y: Math.round(clamp(bottom - size.height, monitor.y,
            Math.max(monitor.y, monitor.y + monitor.height - size.height))),
    };
}

/** The fractions that put a box at `rect` again. */
export function layoutFromRect({rect, monitor}) {
    return {
        fx: (rect.x - monitor.x) / monitor.width,
        fb: (rect.y + rect.height - monitor.y) / monitor.height,
    };
}

/**
 * Where boxes of `sizes` go when nothing is remembered: bottom-centre in
 * `workArea`, the first a gap above `avoidTop` (the HUD pill and draft), each
 * next one above the last.
 */
export function stackDefault({sizes, workArea, avoidTop}) {
    let top = Math.min(avoidTop, workArea.y + workArea.height);
    return sizes.map(size => {
        const y = Math.max(workArea.y, top - GAP - size.height);
        top = y;
        return {
            x: workArea.x + Math.max(0, Math.floor((workArea.width - size.width) / 2)),
            y,
        };
    });
}

/**
 * The box the resize corner at `pointer` makes of `rect`: the top-left stays,
 * the width follows the pointer, and the height becomes a whole number of
 * lines, no more than the monitor has room for.
 */
export function resizedBox({rect, pointer, monitor, strip, lineHeight, statusHeight, padding}) {
    const room = monitor.x + monitor.width - rect.x;
    const width = Math.round(clamp(pointer.x - rect.x, Math.min(MIN_WIDTH * monitor.width, room), room));
    const inner = pointer.y - rect.y - statusHeight - 2 * padding;
    const most = linesThatFit({height: monitor.height, strip, lineHeight, statusHeight, padding});
    const lines = Math.min(linesForHeight(inner, lineHeight), most);
    return {
        width,
        lines,
        height: boxHeight({lines, lineHeight, statusHeight, padding}),
        x: rect.x,
        y: rect.y,
    };
}

/** Whether `point` is in `rect` or within `slack` of it. */
export function nearRect(rect, point, slack) {
    return point.x >= rect.x - slack && point.x <= rect.x + rect.width + slack &&
        point.y >= rect.y - slack && point.y <= rect.y + rect.height + slack;
}

/** What was remembered of each box's place and size, by setup id. */
export function parseLayouts(json) {
    let wire;
    try {
        wire = JSON.parse(json);
    } catch {
        return {};
    }
    if (wire === null || typeof wire !== 'object' || Array.isArray(wire))
        return {};
    const kept = {};
    for (const [id, v] of Object.entries(wire)) {
        if (![v?.fx, v?.fb, v?.width, v?.lines].every(Number.isFinite))
            continue;
        kept[id] = {
            monitor: Number.isInteger(v.monitor) ? Math.max(0, v.monitor) : 0,
            fx: clamp(v.fx, 0, 1),
            fb: clamp(v.fb, 0, 1),
            width: clampWidth(v.width),
            lines: Math.max(MIN_LINES, Math.round(v.lines)),
        };
    }
    return kept;
}

export function serializeLayouts(layouts) {
    return JSON.stringify(layouts);
}
