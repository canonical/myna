// captionsPlace.test.js - GJS contract test for the captions overlay's
// parsing, wording, placement and sentence logic. No Shell, no D-Bus.
//
//     gjs -m test/captionsPlace.test.js        (from extensions/myna-shell/)

import System from 'system';

import {
    DEFAULT_LINES, GAP, MAX_LINES, PAUSE_KEEP_MS, bodyOf, boxHeight, clampWidth, finishedSentences,
    layoutFromRect, linesForHeight, linesForMessage, titleOf, markupOf, nearRect, parseCaptions, parseLayouts,
    placeBox, resizedBox, serializeLayouts, splitStable, stackDefault, trackQuiet,
} from '../captionsPlace.js';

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

const caption = (over = {}) => ({
    id: 'a', name: 'Meeting', source: '', stream: '', status: 'listening', message: '', text: '',
    stable: 0, ...over,
});

// --- The property ------------------------------------------------------------

eq('the property reads as its captions',
    parseCaptions('{"captions":[{"id":"a","name":"A","status":"waiting","message":"Gone","text":"Hi","stable":2}]}'),
    [caption({id: 'a', name: 'A', status: 'waiting', message: 'Gone', text: 'Hi', stable: 2})]);
eq('an empty property is no captions', parseCaptions(''), []);
eq('unreadable text is no captions', parseCaptions('{'), []);
eq('a property of another shape is no captions', parseCaptions('{"captions":3}'), []);
eq('an entry with no id is dropped',
    parseCaptions('{"captions":[{"name":"x"},{"id":"b"}]}').map(c => c.id), ['b']);
eq('missing fields read as empty',
    parseCaptions('{"captions":[{"id":"b"}]}'),
    [{id: 'b', name: '', source: '', stream: '', status: 'starting', message: '', text: '', stable: 0}]);

eq('source and stream are read when the daemon sends them',
    parseCaptions('{"captions":[{"id":"a","name":"N","source":"Firefox","stream":"Daily standup"}]}')
        .map(c => [c.source, c.stream]), [['Firefox', 'Daily standup']]);

// --- The title ---------------------------------------------------------------

eq('the title is the app and the stream',
    titleOf(caption({source: 'Firefox', stream: 'Daily standup'})), 'Firefox \u00b7 Daily standup');
eq('the app alone when the stream has no name', titleOf(caption({source: 'Firefox'})), 'Firefox');
eq('the stream alone when the app is unknown', titleOf(caption({stream: 'Radio'})), 'Radio');
eq('the setup name when both are empty', titleOf(caption({name: 'Meeting'})), 'Meeting');
eq('blanks count as empty', titleOf(caption({source: ' ', stream: '', name: 'M'})), 'M');

// --- Settled and guessed words ----------------------------------------------

eq('stable is a byte count: the guess starts there',
    splitStable('hello world', 5), ['hello', ' world']);
eq('bytes are not characters: a two-byte letter counts twice',
    splitStable('café au lait', 5), ['café', ' au lait']);
eq('three-byte characters count thrice',
    splitStable('こんにちは', 6), ['こん', 'にちは']);
eq('a count past the end is all settled', splitStable('hi', 99), ['hi', '']);
eq('a count inside a character settles whole characters only',
    splitStable('éé', 3), ['é', 'é']);
eq('zero settles nothing', splitStable('hi', 0), ['', 'hi']);

eq('settled words are plain, the guess is grey',
    markupOf('hello', ' wor'),
    'hello<span foreground="#a9a9a9"> wor</span>');
eq('markup characters are escaped', markupOf('a < b', ' & c'),
    'a &lt; b<span foreground="#a9a9a9"> &amp; c</span>');
eq('no guess, no span', markupOf('hello', ''), 'hello');
eq('the guess takes the colour it is given', markupOf('hello', ' wor', '#5a5a5a'),
    'hello<span foreground="#5a5a5a"> wor</span>');

// --- A pause keeps the last words for five seconds ----------------------------

const listening = caption({text: 'one two', stable: 3});
const waiting = caption({status: 'waiting', message: 'Waiting for Firefox to play.',
    text: 'one two', stable: 7});

let quiet = trackQuiet(new Map(), [listening], 1000);
eq('listening is never quiet', [...quiet], []);
quiet = trackQuiet(quiet, [waiting], 2000);
eq('quiet since the status turned', [...quiet], [['a', 2000]]);
quiet = trackQuiet(quiet, [waiting], 4000);
eq('and keeps that time while it lasts', [...quiet], [['a', 2000]]);
eq('words stay for the first five seconds',
    bodyOf(waiting, quiet.get('a'), 2000 + PAUSE_KEEP_MS - 1),
    {kind: 'words', stable: 'one two', tail: ''});
eq('then the waiting message replaces them',
    bodyOf(waiting, quiet.get('a'), 2000 + PAUSE_KEEP_MS),
    {kind: 'message', text: 'Waiting for Firefox to play.'});
eq('words that resume end the quiet', [...trackQuiet(quiet, [listening], 9000)], []);
eq('a setup that goes is forgotten', [...trackQuiet(quiet, [], 9000)], []);
eq('with no words yet the message shows at once',
    bodyOf(caption({status: 'waiting', message: 'Gone'}), 0, 0),
    {kind: 'message', text: 'Gone'});
eq('an unavailable setup says why at once, even with old words',
    bodyOf(caption({status: 'unavailable', message: 'Needs a model', text: 'x', stable: 1}), undefined, 0),
    {kind: 'message', text: 'Needs a model'});
eq('listening with nothing heard yet has an empty body',
    bodyOf(caption(), undefined, 0), {kind: 'message', text: ''});
eq('listening words are split at the settled count',
    bodyOf(caption({text: 'ab cd', stable: 2}), undefined, 0),
    {kind: 'words', stable: 'ab', tail: ' cd'});

// --- Size ------------------------------------------------------------------

eq('a width is kept between a fifth and the whole monitor',
    [clampWidth(0.01), clampWidth(0.5), clampWidth(3)], [0.2, 0.5, 1]);
eq('a box is its lines tall, plus the status and the padding',
    boxHeight({lines: 2, lineHeight: 40, statusHeight: 20, padding: 14}), 2 * 40 + 20 + 28);
eq('a height asks for the nearest whole number of lines',
    [linesForHeight(99, 40), linesForHeight(119, 40), linesForHeight(121, 40)], [2, 3, 3]);
eq('lines stay between one and the most', [linesForHeight(1, 40), linesForHeight(9000, 40)],
    [1, MAX_LINES]);
eq('a message gets as many lines as it wraps to, never fewer',
    [linesForMessage(40, 40), linesForMessage(41, 40), linesForMessage(0, 40)], [1, 2, 1]);
eq('but not past the most', linesForMessage(9000, 40), MAX_LINES);
eq('two lines are the start', DEFAULT_LINES, 2);

// --- Placement ---------------------------------------------------------------

const MONITOR = {x: 0, y: 0, width: 2000, height: 1000};

eq('a box sits at its fraction of the monitor, bottom edge as stored',
    placeBox({layout: {fx: 0.25, fb: 0.9}, size: {width: 800, height: 100}, monitor: MONITOR}),
    {x: 500, y: 800});
eq('a box on a second monitor is offset by it',
    placeBox({layout: {fx: 0.5, fb: 1}, size: {width: 400, height: 100},
        monitor: {x: 2000, y: 0, width: 2000, height: 1000}}),
    {x: 3000, y: 900});
eq('a box cannot be placed off the right edge',
    placeBox({layout: {fx: 0.99, fb: 0.5}, size: {width: 400, height: 100}, monitor: MONITOR}).x, 1600);
eq('nor above the top',
    placeBox({layout: {fx: 0, fb: 0.01}, size: {width: 400, height: 100}, monitor: MONITOR}).y, 0);
eq('the layout of a box is its left edge and bottom edge as fractions',
    layoutFromRect({rect: {x: 500, y: 800, width: 800, height: 100}, monitor: MONITOR}),
    {fx: 0.25, fb: 0.9});
eq('and it survives the round trip',
    placeBox({layout: layoutFromRect({rect: {x: 123, y: 456, width: 700, height: 90}, monitor: MONITOR}),
        size: {width: 700, height: 90}, monitor: MONITOR}), {x: 123, y: 456});

const WORK = {x: 0, y: 32, width: 1920, height: 1048};
eq('the first box is bottom-centre, a gap above what it must clear',
    stackDefault({sizes: [{width: 800, height: 100}], workArea: WORK, avoidTop: 900}),
    [{x: 560, y: 900 - GAP - 100}]);
eq('the second is stacked above the first',
    stackDefault({sizes: [{width: 800, height: 100}, {width: 600, height: 80}], workArea: WORK, avoidTop: 900}),
    [{x: 560, y: 788}, {x: 660, y: 788 - GAP - 80}]);
eq('a stack is kept inside the work area',
    stackDefault({sizes: [{width: 800, height: 100}], workArea: WORK, avoidTop: 40})[0].y, 32);

// --- Resizing ----------------------------------------------------------------

const GEOM = {lineHeight: 40, statusHeight: 20, padding: 14};
eq('dragging the corner sets the width and the lines, keeping the top-left',
    resizedBox({rect: {x: 100, y: 500, width: 800, height: 128}, pointer: {x: 1300, y: 720},
        monitor: MONITOR, ...GEOM}),
    {width: 1200, lines: 4, height: 4 * 40 + 20 + 28, x: 100, y: 500});
eq('a corner dragged too small stops at one line and the least width',
    resizedBox({rect: {x: 100, y: 500, width: 800, height: 128}, pointer: {x: 110, y: 505},
        monitor: MONITOR, ...GEOM}),
    {width: 400, lines: 1, height: 40 + 20 + 28, x: 100, y: 500});
eq('a corner dragged past the monitor stops at its edge',
    resizedBox({rect: {x: 100, y: 500, width: 800, height: 128}, pointer: {x: 9000, y: 740},
        monitor: MONITOR, ...GEOM}).width, 1900);

// --- Where the pointer is ------------------------------------------------------

const RECT = {x: 100, y: 100, width: 200, height: 50};
eq('inside a box is near it', nearRect(RECT, {x: 150, y: 120}, 8), true);
eq('a little outside is still near', nearRect(RECT, {x: 305, y: 120}, 8), true);
eq('far outside is not', nearRect(RECT, {x: 400, y: 120}, 8), false);
eq('nor above it', nearRect(RECT, {x: 150, y: 80}, 8), false);

// --- What is remembered ------------------------------------------------------

const KEPT = {a: {monitor: 1, fx: 0.25, fb: 0.9, width: 0.5, lines: 3}};
eq('layouts survive a round trip', parseLayouts(serializeLayouts(KEPT)), KEPT);
eq('unreadable text remembers nothing', parseLayouts('{'), {});
eq('an array remembers nothing', parseLayouts('[1]'), {});
eq('a bad entry is dropped, the good one kept',
    parseLayouts('{"a":{"monitor":0,"fx":0.1,"fb":0.5,"width":0.4,"lines":2},"b":{"fx":"x"}}'),
    {a: {monitor: 0, fx: 0.1, fb: 0.5, width: 0.4, lines: 2}});
eq('values are held to their range',
    parseLayouts('{"a":{"monitor":-3,"fx":9,"fb":-1,"width":9,"lines":99}}'),
    {a: {monitor: 0, fx: 1, fb: 0, width: 1, lines: MAX_LINES}});

// --- Finished sentences, for a screen reader ---------------------------------

eq('a sentence that ended is told once',
    finishedSentences('Hello there. How are', 0),
    {sentences: ['Hello there.'], upTo: 13});
eq('and not again',
    finishedSentences('Hello there. How are', 13), {sentences: [], upTo: 13});
eq('the next one follows when it ends',
    finishedSentences('Hello there. How are you? Fine', 13),
    {sentences: ['How are you?'], upTo: 26});
eq('several at once are told in order',
    finishedSentences('One. Two! Three?', 0),
    {sentences: ['One.', 'Two!', 'Three?'], upTo: 16});
eq('an unfinished sentence waits', finishedSentences('no end yet', 0), {sentences: [], upTo: 0});
eq('a number is not a sentence end', finishedSentences('It costs 3.50 euros', 0),
    {sentences: [], upTo: 0});
eq('the end of the words ends a sentence only with its mark',
    finishedSentences('Done.', 0), {sentences: ['Done.'], upTo: 5});
eq('a transcript that shrank starts over from what it holds',
    finishedSentences('Hi. You', 40), {sentences: [], upTo: 4});
eq('full stops of other scripts end a sentence',
    finishedSentences('こんにちは。 Next', 0),
    {sentences: ['こんにちは。'], upTo: 7});

System.exit(failures ? 1 : 0);
