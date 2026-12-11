// draftPlace.js - where the draft of a dictation is drawn, and what it says.
// Pure (no gi imports), so it runs under plain gjs in test/.

/** How far above the work area's bottom the draft sits with no pill
 * hosted: about where the HUD pill is anchored. */
export const FALLBACK_BOTTOM = 120;

/** The most text shown; a long dictation shows its end. */
export const DRAFT_LIMIT = 600;

function clamp(value, low, high) {
    return Math.max(low, Math.min(value, high));
}

/**
 * Place a draft of `size` bottom-centre in `workArea`, where the pill sits,
 * for when no pill is hosted.
 *
 * @returns {{x: number, y: number}}
 */
export function placeWithoutPill({size, workArea}) {
    const right = workArea.x + workArea.width - size.width;
    const bottom = workArea.y + workArea.height - size.height;
    return {
        x: clamp(workArea.x + Math.floor((workArea.width - size.width) / 2),
            workArea.x, Math.max(workArea.x, right)),
        y: clamp(bottom - FALLBACK_BOTTOM, workArea.y, Math.max(workArea.y, bottom)),
    };
}

/** Space between the HUD pill and a draft drawn above it. */
export const PILL_GAP = 14;

/** Side of the square, turned 45 degrees, that points at the pill. */
export const TAIL_SIZE = 16;

/** The bubble's corner radius. Its tail must stay on the flat bottom edge,
 * clear of the corners, or it reads as detached from it. */
export const BUBBLE_RADIUS = 20;

/**
 * Place a draft of `size` just above the HUD pill and centred on it, kept
 * inside `workArea`.
 */
export function placeAbovePill({pill, size, workArea}) {
    const right = workArea.x + workArea.width - size.width;
    const bottom = workArea.y + workArea.height - size.height;
    return {
        x: clamp(pill.x + Math.floor((pill.width - size.width) / 2),
            workArea.x, Math.max(workArea.x, right)),
        y: clamp(pill.y - PILL_GAP - size.height,
            workArea.y, Math.max(workArea.y, bottom)),
    };
}

/**
 * Place the tail of the bubble at `bubble`, pointing at the pill's centre.
 *
 * The square is centred on the bubble's bottom edge, 1px inside it, so the
 * two meet without a hairline seam. When the bubble had to move off the pill
 * to stay inside the work area, the tail slides along the flat bottom edge so
 * it follows the pill without leaving the bubble.
 *
 * @returns {{x: number, y: number}} the square's top-left, before rotation.
 */
export function tailAbovePill({pill, bubble}) {
    const left = bubble.x + BUBBLE_RADIUS;
    const right = bubble.x + bubble.width - BUBBLE_RADIUS - TAIL_SIZE;
    const centre = pill.x + pill.width / 2;
    return {
        x: Math.round(clamp(centre - TAIL_SIZE / 2, left, Math.max(left, right))),
        y: Math.round(bubble.y + bubble.height - 1 - TAIL_SIZE / 2),
    };
}

/** The furthest a cut looks for the next word: text with no space that
 * near (Chinese, Japanese, Thai) is cut where it must be. */
export const WORD_MAX = 30;

/** The end of `text`, cut at a word and marked, when it is over `limit`. */
export function draftEnd(text, limit = DRAFT_LIMIT) {
    const chars = Array.from(text);
    if (chars.length <= limit)
        return text;
    const start = chars.length - limit;
    const end = chars.slice(start);
    const space = chars[start - 1] === ' ' ? -1 : end.slice(0, WORD_MAX).indexOf(' ');
    return `…${end.slice(space + 1).join('')}`;
}

function escape(text) {
    return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

/**
 * Pango markup for a draft: the settled text, then the recogniser's current
 * guess dimmed. Empty when there is nothing to show.
 */
export function draftMarkup(stable, tail, limit = DRAFT_LIMIT) {
    const joined = stable && tail ? `${stable} ${tail}` : stable + tail;
    if (!joined.trim())
        return '';
    const shown = draftEnd(joined, limit);
    const guess = Math.min(tail.length, shown.length);
    const settled = shown.slice(0, shown.length - guess);
    const dimmed = shown.slice(shown.length - guess);
    return escape(settled) +
        (dimmed ? `<span alpha="55%">${escape(dimmed)}</span>` : '');
}
