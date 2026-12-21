// captionsLook.test.js - GJS contract test for the look the user gave the
// captions overlay: what the daemon's CaptionsLook property says, and the
// styles it makes. No Shell, no D-Bus.
//
//     gjs -m test/captionsLook.test.js        (from extensions/myna-shell/)

import System from 'system';

import {ENGLISH, fontStyle, parseLabels, parseLook, stylesOf} from '../captionsLook.js';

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

const check = (name, ok) => eq(name, !!ok, true);

// What the overlay drew before there were settings, spelled out.
const TODAY = {
    box: 'background-color: #2f2f2f; border-radius: 20px; color: #ffffff',
    body: 'font-family: "Ubuntu Sans"; font-weight: 500; font-size: 26pt; color: #ffffff',
    note: 'font-size: 14pt; font-style: italic; color: #ffffff',
    pill: 'background-color: rgba(30, 30, 30, 0.92); border-radius: 14px; ' +
        'padding: 3px 10px; spacing: 6px; color: #ffffff; font-size: 10pt',
    close: 'background-color: rgba(30, 30, 30, 0.92); border-radius: 14px; ' +
        'color: #ffffff; padding: 0',
    turnOff: 'background-color: #f4f4f4; color: #111111; border: 1px solid rgba(0, 0, 0, 0.6); ' +
        'border-radius: 16px; padding: 4px 16px; font-size: 13pt; font-weight: bold',
    bar: 'background-color: rgba(255, 255, 255, 0.7); border-radius: 2px',
    guess: '#a9a9a9',
};

// --- The property ------------------------------------------------------------

const NONE = {font: null, opacity: null, tint: null, ink: null, tentative: null, shadow: null, fade: true};

eq('nothing set is nothing', parseLook('{}'), NONE);
eq('a property the daemon has not published yet is nothing', parseLook(''), NONE);
eq('undefined is nothing', parseLook(undefined), NONE);
eq('unreadable text is nothing', parseLook('{'), NONE);
eq('another shape is nothing', parseLook('[1]'), NONE);
eq('a whole property reads',
    parseLook('{"font":"Serif 30","opacity":0.3,"tint":"#ffffff","ink":"#141414",' +
        '"tentative":"#555555","shadow":"#ffffff"}'),
    {font: 'Serif 30', opacity: 0.3, tint: '#ffffff', ink: '#141414', tentative: '#555555',
        shadow: '#ffffff', fade: true});
eq('parts of the wrong kind are dropped',
    parseLook('{"font":3,"opacity":"x","tint":"white","ink":"#12","tentative":7,"shadow":"#GGGGGG"}'),
    NONE);
eq('opacity is kept between nothing and all',
    [parseLook('{"opacity":7}').opacity, parseLook('{"opacity":-1}').opacity], [1, 0]);

eq('fading is on unless the daemon says off',
    [parseLook('{}').fade, parseLook('{"fade":false}').fade, parseLook('{"fade":true}').fade,
        parseLook('{"fade":"no"}').fade], [true, false, true, true]);

// --- Unset is today's look -----------------------------------------------------

eq('with nothing set the styles are the ones the overlay always had',
    {...stylesOf(NONE), halo: undefined}, {...TODAY, halo: undefined});

// --- The font ------------------------------------------------------------------

eq('a font description gives family, weight, style and size',
    fontStyle('Serif Bold Italic 30'),
    'font-family: "Serif"; font-weight: 700; font-style: italic; font-size: 30pt');
eq('a regular face is normal, not the overlay\'s medium',
    fontStyle('Ubuntu Sans 12'),
    'font-family: "Ubuntu Sans"; font-weight: 400; font-size: 12pt');
eq('oblique and light are kept',
    fontStyle('Noto Sans Light Oblique 18'),
    'font-family: "Noto Sans"; font-weight: 300; font-style: oblique; font-size: 18pt');
eq('a family list becomes a CSS list',
    fontStyle('Noto Serif, DejaVu Serif 20'),
    'font-family: "Noto Serif", "DejaVu Serif"; font-weight: 400; font-size: 20pt');
eq('a size in pixels stays in pixels',
    fontStyle('Serif 40px'),
    'font-family: "Serif"; font-weight: 400; font-size: 40px');
eq('a fractional size is kept',
    fontStyle('Serif 13.5'),
    'font-family: "Serif"; font-weight: 400; font-size: 13.5pt');
eq('a description without a size keeps the overlay\'s',
    fontStyle('Serif Italic'),
    'font-family: "Serif"; font-weight: 400; font-style: italic; font-size: 26pt');
eq('a quote in a family cannot break out of the style',
    fontStyle('Evil"; color: red; x" 12'),
    'font-family: "Evil\\"; color: red; x\\""; font-weight: 400; font-size: 12pt');

const styled = over => stylesOf({...NONE, ...over});

check('the body takes the chosen font',
    styled({font: 'Serif Italic 30'}).body.startsWith('font-family: "Serif"; font-weight: 400; ' +
        'font-style: italic; font-size: 30pt;'));
eq('a font alone leaves the colours as they were',
    [styled({font: 'Serif 30'}).box, styled({font: 'Serif 30'}).pill], [TODAY.box, TODAY.pill]);

// --- Opacity and tint ----------------------------------------------------------

eq('opacity alone fades the default tint',
    styled({opacity: 0.3, shadow: '#000000', ink: '#ffffff', tentative: '#a9a9a9'}).box,
    'background-color: rgba(47, 47, 47, 0.3); border-radius: 20px; color: #ffffff');
const light = styled({tint: '#fff3b0', opacity: 0.3, ink: '#141414', tentative: '#5a5a5a',
    shadow: '#ffffff'});
eq('the tint colours the box at the chosen opacity',
    light.box, 'background-color: rgba(255, 243, 176, 0.3); border-radius: 20px; color: #141414');
eq('the title pill takes the tint and the words\' colour',
    light.pill,
    'background-color: rgba(255, 243, 176, 0.92); border-radius: 14px; padding: 3px 10px; ' +
    'spacing: 6px; color: #141414; font-size: 10pt');
eq('so does the close button',
    light.close,
    'background-color: rgba(255, 243, 176, 0.92); border-radius: 14px; color: #141414; padding: 0');
eq('the resize bars follow the words so they show on a light tint',
    light.bar, 'background-color: rgba(20, 20, 20, 0.7); border-radius: 2px');
eq('the guess colour is the daemon\'s', light.guess, '#5a5a5a');
check('the words are an opaque colour, never faded with the box',
    /color: #141414/.test(light.body) && !/opacity|rgba/.test(light.body.replace(/text-shadow:[^;]*/, '')));
check('a shadow of the opposite colour keeps them readable over any picture',
    light.body.endsWith('text-shadow: 1px 1px 1px rgba(255, 255, 255, 1)'));
eq('the halo under the words is in the shadow\'s colour',
    light.halo, light.body.split('; color:')[0] + '; color: #ffffff; text-shadow: 0 0 4px #ffffff');
eq('with no shadow there is no halo', styled({font: 'Serif 30'}).halo, null);
eq('a full opacity tint is opaque', styled({tint: '#000000', opacity: 1, ink: '#ffffff',
    tentative: '#aaaaaa', shadow: '#000000'}).box,
    'background-color: rgba(0, 0, 0, 1); border-radius: 20px; color: #ffffff');
eq('the tint alone is at the overlay\'s own opacity',
    styled({tint: '#102030', ink: '#ffffff', tentative: '#aaaaaa', shadow: '#000000'}).box,
    'background-color: #102030; border-radius: 20px; color: #ffffff');

eq('the daemon names the controls in the user\'s language',
    parseLabels('{"labels":{"turn_off":"Apagar","off_notice":"Apagado."}}'),
    {turnOff: 'Apagar', turnOffTip: ENGLISH.turnOffTip, hideTip: ENGLISH.hideTip, offNotice: 'Apagado.'});
eq('an older daemon, or nonsense, leaves English', [parseLabels(''), parseLabels('x')], [parseLabels('{}'), parseLabels('{}')]);
eq('Turn Off looks the same on any tint', stylesOf(parseLook('{"tint":"#e11d28"}')).turnOff, stylesOf(parseLook('')).turnOff);

if (failures) {
    print(`${failures} failure(s)`);
    System.exit(1);
}
print('captionsLook: all ok');
