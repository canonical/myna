// captionsLook.js - the look the user gave the captions overlay: the
// daemon's `CaptionsLook` property, and the styles it makes.
//
// With nothing set every style is what the overlay always had. The words'
// colours come from the daemon, which is the one place that decides what
// reads on a tint; the extension only draws them.

import Pango from 'gi://Pango';

const TODAY_TINT = [47, 47, 47];
const TODAY_FAMILY = 'Ubuntu Sans';
const TODAY_SIZE_PT = 26;
const PILL_ALPHA = 0.92;
const HEX = /^#[0-9a-fA-F]{6}$/;

const color = value => typeof value === 'string' && HEX.test(value) ? value.toLowerCase() : null;
const rgb = hex => [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16));
const rgba = (channels, alpha) => `rgba(${channels.join(', ')}, ${alpha})`;

/** What the property carries; a part that is missing or unreadable is null. */
export function parseLook(json) {
    let wire;
    try {
        wire = JSON.parse(json || '{}');
    } catch {
        wire = null;
    }
    if (wire === null || typeof wire !== 'object' || Array.isArray(wire))
        wire = {};
    const font = typeof wire.font === 'string' && wire.font.trim() ? wire.font.trim() : null;
    const opacity = Number.isFinite(wire.opacity) ? Math.max(0, Math.min(wire.opacity, 1)) : null;
    return {
        font,
        opacity,
        tint: color(wire.tint),
        ink: color(wire.ink),
        tentative: color(wire.tentative),
        shadow: color(wire.shadow),
        fade: wire.fade !== false,
    };
}

/** What the controls of the box say, in the user's language: the daemon says them. */
export const ENGLISH = {
    turnOff: 'Turn Off',
    turnOffTip: 'Turn these captions off, also in Myna Settings',
    hideTip: 'Hide until the next sound',
    offNotice: 'Captions are off. Turn them on again in Myna Settings.',
};

/** The labels the property carries; English for any it lacks, as from an older daemon. */
export function parseLabels(json) {
    let wire;
    try {
        wire = JSON.parse(json || '{}')?.labels;
    } catch {
        wire = null;
    }
    const said = (key, then) => typeof wire?.[key] === 'string' && wire[key] !== '' ? wire[key] : then;
    return {
        turnOff: said('turn_off', ENGLISH.turnOff),
        turnOffTip: said('turn_off_tip', ENGLISH.turnOffTip),
        hideTip: said('hide_tip', ENGLISH.hideTip),
        offNotice: said('off_notice', ENGLISH.offNotice),
    };
}

const quote = family => `"${family.trim().replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;

const sizeOf = number => `${Number(number.toFixed(2))}`;

/**
 * The CSS of a Pango font description: family, weight, style and size. What
 * the description leaves out is the font's regular face, bar the family and
 * the size, which stay the overlay's own.
 */
export function fontStyle(font) {
    const desc = Pango.FontDescription.from_string(font);
    const set = desc.get_set_fields();
    const family = set & Pango.FontMask.FAMILY && desc.get_family()
        ? desc.get_family().split(',').map(quote).join(', ')
        : quote(TODAY_FAMILY);
    const style = {
        [Pango.Style.ITALIC]: 'italic',
        [Pango.Style.OBLIQUE]: 'oblique',
    }[desc.get_style()];
    let size = `${TODAY_SIZE_PT}pt`;
    if (set & Pango.FontMask.SIZE) {
        const units = desc.get_size() / Pango.SCALE;
        size = `${sizeOf(units)}${desc.get_size_is_absolute() ? 'px' : 'pt'}`;
    }
    return [`font-family: ${family}`, `font-weight: ${desc.get_weight()}`,
        ...style ? [`font-style: ${style}`] : [], `font-size: ${size}`].join('; ');
}

/** The styles of the box, its words, the title pill, the close button and the resize bars. */
export function stylesOf(look) {
    const ink = look.ink ?? '#ffffff';
    const tint = look.tint ? rgb(look.tint) : TODAY_TINT;
    const font = look.font ? fontStyle(look.font) :
        `font-family: "${TODAY_FAMILY}"; font-weight: 500; font-size: ${TODAY_SIZE_PT}pt`;
    const shadow = look.shadow ? `; text-shadow: 1px 1px 1px ${rgba(rgb(look.shadow), 1)}` : '';
    const halo = look.shadow ? `${font}; color: ${look.shadow}; text-shadow: 0 0 4px ${look.shadow}` : null;
    const fill = look.opacity !== null ? rgba(tint, look.opacity) :
        look.tint ?? '#2f2f2f';
    const chrome = look.tint ? rgba(tint, PILL_ALPHA) : 'rgba(30, 30, 30, 0.92)';
    return {
        box: `background-color: ${fill}; border-radius: 20px; color: ${ink}`,
        body: `${font}; color: ${ink}${shadow}`,
        halo,
        note: `font-size: 14pt; font-style: italic; color: ${ink}${shadow}`,
        pill: `background-color: ${chrome}; border-radius: 14px; padding: 3px 10px; ` +
            `spacing: 6px; color: ${ink}; font-size: 10pt`,
        close: `background-color: ${chrome}; border-radius: 14px; color: ${ink}; padding: 0`,
        // A button on any desktop and any tint: fixed light fill, dark ink, dark edge.
        turnOff: 'background-color: #f4f4f4; color: #111111; border: 1px solid rgba(0, 0, 0, 0.6); ' +
            'border-radius: 16px; padding: 4px 16px; font-size: 13pt; font-weight: bold',
        bar: `background-color: ${rgba(rgb(ink), 0.7)}; border-radius: 2px`,
        guess: look.tentative ?? '#a9a9a9',
    };
}
