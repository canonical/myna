// captionsPlace.test.js - GJS contract test for the captions overlay's
// parsing, wording, placement and sentence logic. No Shell, no D-Bus.
//
//     gjs -m test/captionsPlace.test.js        (from extensions/myna-shell/)

import System from 'system';

import {
    DEFAULT_LINES, GAP, MAX_MESSAGE_LINES, PAUSE_KEEP_MS, applyLiveSpeakerRename, bodyOf, NOTICE_MS,
    boxHeight, clampWidth, layoutFromRect, linesForHeight, linesForMessage, linesThatFit,
    titleOf, markupOf, markupOfPast, markupOfWithSpeakers, nearRect, parseCaptions, parseLayouts, parsePast, placeBox, scrolledTo,
    plainWithSpeakers, resizedBox, serializeLayouts, shareStrip, speakerLabel, speakersInTurns, splitStable,
    stackDefault, trackPresence, fadeDue, withFarewell, FAREWELL_MS, controlsShown,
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
    stable: 0, notice: '', playing: null, overlay: true, ...over,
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
    [{id: 'b', name: '', source: '', stream: '', status: 'starting', message: '', text: '', stable: 0, notice: '', playing: null, overlay: true}]);

eq('a setup without captions on screen says so',
    parseCaptions('{"captions":[{"id":"a","overlay":false},{"id":"b","overlay":true},{"id":"c"}]}')
        .map(c => c.overlay), [false, true, true]);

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

// --- A box comes with sound and goes five seconds after a pause --------------

const sound = (over = {}) => caption({text: 'one two', stable: 3, playing: true, ...over});
const paused = (over = {}) => caption({status: 'waiting', message: 'Waiting for Firefox to play.',
    text: 'one two', stable: 7, playing: false, ...over});
const track = (...steps) => steps.reduce((p, [c, t]) => trackPresence(p, [c], t), new Map());
const body = (c, presence, now, fade) => bodyOf(c, presence.get('a'), now, fade);
const WORDS = {kind: 'words', stable: 'one two', tail: ''};

eq('no sound, nothing said before: no box (login, an app never played)',
    body(paused({text: ''}), track([paused({text: ''}), 0]), 0), null);
eq('old words in a daemon that never saw sound play are not shown',
    body(paused(), track([paused(), 0]), 0), null);
eq('with sound the words show', body(sound(), track([sound(), 0]), 0), {kind: 'words', stable: 'one', tail: ' two'});
eq('with sound and no words yet, a bare box says nothing',
    body(sound({text: ''}), track([sound({text: ''}), 0]), 0), null);
eq('a problem shows in a box while sound flows',
    body(sound({text: '', status: 'failed', message: 'No model'}),
        track([sound({text: ''}), 0]), 0), {kind: 'message', text: 'No model'});
eq('a problem with no sound is for Settings alone',
    body(paused({text: '', status: 'failed', message: 'No model'}), track([paused({text: ''}), 0]), 0), null);
const pause = track([sound(), 1000], [paused(), 2000], [paused(), 4000]);
eq('quiet since the pause', [...pause], [['a', {shown: true, quietSince: 2000, notice: null}]]);
eq('words stay for the first five seconds', body(paused(), pause, 2000 + PAUSE_KEEP_MS - 1), WORDS);
eq('then the box goes, and no message replaces it', body(paused(), pause, 2000 + PAUSE_KEEP_MS), null);
eq('with fading off the words stay', body(paused(), pause, 99999, false), WORDS);
eq('sound again brings it back', body(sound(), trackPresence(pause, [sound()], 9000), 9000).kind, 'words');
eq('sound ends the quiet', [...trackPresence(pause, [sound()], 9000)], [['a', {shown: true, quietSince: null, notice: null}]]);
eq('a setup that goes is forgotten', [...trackPresence(pause, [], 9000)], []);
eq('a pause, a long wait, play: a box again',
    body(sound(), trackPresence(trackPresence(pause, [paused()], 30000), [sound()], 31000), 31000).kind, 'words');
eq('the fade is due five seconds after the pause', fadeDue(pause, 3000), 4000);
eq('nothing is due with fading off', fadeDue(pause, 3000, false), null);
eq('nothing is due before a box was shown',
    fadeDue(track([paused(), 0]), 3000), null);

// A step that cannot run is said once, also over words.
const WHY = 'A step cannot run here, so the words show as they were heard';
const noted = (over = {}) => sound({notice: WHY, ...over});
const first = track([noted({text: ''}), 1000]);
eq('the notice shows alone before any words', body(noted({text: ''}), first, 1000),
    {kind: 'message', text: WHY});
const withWords = track([noted({text: ''}), 1000], [noted(), 2000]);
eq('and over the words that follow', body(noted(), withWords, 2000),
    {kind: 'words', stable: 'one', tail: ' two', notice: WHY});
eq('until it has been said for a while', body(noted(), withWords, 1000 + NOTICE_MS),
    {kind: 'words', stable: 'one', tail: ' two'});
eq('and not again while it lasts',
    body(noted(), trackPresence(withWords, [noted()], 1000 + NOTICE_MS + 9000), 1000 + NOTICE_MS + 9000).notice, undefined);
eq('it is not counted down while no box can show it',
    track([paused({notice: WHY}), 0]).get('a').notice, {text: WHY, since: null});
eq('a wake is due when the notice ends', fadeDue(withWords, 3000), 1000 + NOTICE_MS - 3000);
eq('a notice that goes is forgotten', trackPresence(withWords, [sound()], 5000).get('a').notice, null);

// A daemon that does not say whether sound flows keeps the old boxes.
const old = (over = {}) => caption({playing: null, ...over});
const oldWaiting = old({status: 'waiting', message: 'Waiting for Firefox to play.', text: 'one two', stable: 7});
const oldPause = track([old({text: 'one two', stable: 3}), 1000], [oldWaiting, 2000]);
eq('an older daemon: words stay five seconds', body(oldWaiting, oldPause, 2000 + PAUSE_KEEP_MS - 1), WORDS);
eq('an older daemon: then the waiting message',
    body(oldWaiting, oldPause, 2000 + PAUSE_KEEP_MS), {kind: 'message', text: 'Waiting for Firefox to play.'});
eq('an older daemon: a setup with nothing heard shows its message at once',
    body(old({status: 'waiting', message: 'Gone'}), new Map(), 0), {kind: 'message', text: 'Gone'});
eq('an older daemon: an unavailable setup says why',
    body(old({status: 'unavailable', message: 'Needs a model', text: 'x', stable: 1}), new Map(), 0),
    {kind: 'message', text: 'Needs a model'});
eq('parseCaptions says whether sound flows, or nothing',
    parseCaptions('{"captions":[{"id":"a","playing":true},{"id":"b","playing":false},{"id":"c"}]}')
        .map(c => c.playing), [true, false, null]);

// --- Size ------------------------------------------------------------------

eq('a width is kept between a fifth and the whole monitor',
    [clampWidth(0.01), clampWidth(0.5), clampWidth(3)], [0.2, 0.5, 1]);
eq('a box is its lines tall, plus the status and the padding',
    boxHeight({lines: 2, lineHeight: 40, statusHeight: 20, padding: 14}), 2 * 40 + 20 + 28);
eq('a height asks for the nearest whole number of lines',
    [linesForHeight(99, 40), linesForHeight(119, 40), linesForHeight(121, 40)], [2, 3, 3]);
eq('a height is never less than one line', linesForHeight(1, 40), 1);
eq('a monitor takes the whole lines left beside the pill, the status and the padding',
    linesThatFit({height: 1000, strip: 30, lineHeight: 40, statusHeight: 20, padding: 14}), 23);
eq('and one line however little room it has',
    linesThatFit({height: 50, strip: 30, lineHeight: 40, statusHeight: 20, padding: 14}), 1);
eq('a message gets as many lines as it wraps to, never fewer',
    [linesForMessage(40, 40), linesForMessage(41, 40), linesForMessage(0, 40)], [1, 2, 1]);
eq('but not past the most', linesForMessage(9000, 40), MAX_MESSAGE_LINES);
eq('two lines are the start', DEFAULT_LINES, 2);

const STRIP = {room: 1000, title: 700, count: 4, button: 100, gap: 6};
eq('with no speakers the title may take the strip',
    [shareStrip({...STRIP, count: 0, speakers: 0}), shareStrip({...STRIP, title: 1200, count: 0, speakers: 0})],
    [{folded: false, title: 700}, {folded: false, title: 1000}]);
eq('speakers that fit beside the title leave it whole',
    shareStrip({...STRIP, speakers: 200}), {folded: false, title: 700});
eq('the title is shortened before the speakers are folded',
    shareStrip({...STRIP, speakers: 594}), {folded: false, title: 400});
eq('speakers that would shorten it further are folded into a button',
    shareStrip({...STRIP, speakers: 595}), {folded: true, title: 700});
eq('a short title leaves more room for speakers',
    shareStrip({...STRIP, title: 100, speakers: 800}), {folded: false, title: 100});
eq('a fifth speaker folds them, room or not',
    shareStrip({...STRIP, title: 100, count: 5, speakers: 200}), {folded: true, title: 100});
eq('a narrow box still has the button inside it',
    shareStrip({room: 150, title: 700, count: 2, speakers: 800, button: 100, gap: 6}), {folded: true, title: 44});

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

const GEOM = {strip: 30, lineHeight: 40, statusHeight: 20, padding: 14};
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
eq('a corner dragged down the monitor takes all the lines on the way',
    resizedBox({rect: {x: 100, y: 40, width: 800, height: 128}, pointer: {x: 900, y: 728},
        monitor: MONITOR, ...GEOM}).lines, 16);
eq('but no more than the monitor has room for',
    resizedBox({rect: {x: 100, y: 40, width: 800, height: 128}, pointer: {x: 900, y: 5000},
        monitor: MONITOR, ...GEOM}).lines, 23);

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
    {a: {monitor: 0, fx: 1, fb: 0, width: 1, lines: 99}});

// --- Live speaker chips and session-only rename ------------------------------

const turnsJson = JSON.stringify({
    captions: [{
        id: 'a', name: 'Meeting', status: 'listening', text: 'Hello there. Hi back. Unsettled',
        stable: 21, playing: true,
        turns: [{speaker: 1, start: 0, end: 12}, {speaker: 2, start: 13, end: 21}],
    }],
});
const parsedWithTurns = parseCaptions(turnsJson);
eq('speaker turns are parsed when present',
    parsedWithTurns[0].turns, [{speaker: 1, start: 0, end: 12}, {speaker: 2, start: 13, end: 21}]);
eq('distinct speakers preserve order of first speech',
    speakersInTurns(parsedWithTurns[0].turns), [1, 2]);

const liveNames = new Map();
eq('settled words carry speaker chips and unsettled tail carries none',
    markupOfWithSpeakers('Hello there. Hi back.', 'Unsettled', parsedWithTurns[0].turns, liveNames, '#aaa'),
    '<b>Speaker 1:</b> Hello there.\n<b>Speaker 2:</b> Hi back. <span foreground="#aaa">Unsettled</span>');
eq('the halo under the words has their bold labels, and the guess in its own colour',
    markupOfWithSpeakers('Hello there. Hi back.', 'Unsettled <3', parsedWithTurns[0].turns, liveNames, null),
    '<b>Speaker 1:</b> Hello there.\n<b>Speaker 2:</b> Hi back. Unsettled &lt;3');
eq('and without speakers it is the plain words', markupOf('a & b', ' c', null), 'a &amp; b c');
eq('renaming speaker 2 updates earlier lines immediately',
    [applyLiveSpeakerRename(liveNames, 2, 'Alice'),
        plainWithSpeakers('Hello there. Hi back.', 'Unsettled', parsedWithTurns[0].turns, liveNames)],
    ['Alice', 'Speaker 1: Hello there.\nAlice: Hi back. Unsettled']);
eq('empty rename reverts to Speaker N',
    [applyLiveSpeakerRename(liveNames, 2, '   '), speakerLabel(2, liveNames)],
    ['Speaker 2', 'Speaker 2']);

eq('a page of the past is read, and a broken one ends it',
    [parsePast('{"said":[{"speaker":2,"text":"Hi"},{"text":"a < b"},{"text":""},7],"before":4}'),
        parsePast(''), parsePast('[]')],
    [{said: [{text: 'Hi', speaker: 2}, {text: 'a < b', speaker: null}], before: 4},
        {said: [], before: 0}, {said: [], before: 0}]);
eq('the past names who spoke, and no one else',
    markupOfPast([{text: 'Hi', speaker: 2}, {text: 'a < b', speaker: null}], new Map([[2, 'Ann & Co']])),
    '<b>Ann &amp; Co:</b> Hi\na &lt; b');
eq('scrolling stops at the newest and the oldest words',
    [scrolledTo({offset: 0, by: -10, content: 100, room: 40}), scrolledTo({offset: 0, by: 25, content: 100, room: 40}),
        scrolledTo({offset: 50, by: 25, content: 100, room: 40}), scrolledTo({offset: 0, by: 25, content: 30, room: 40})],
    [0, 25, 60, 0]);
eq('a caption says where its past ends, and one from before that has none',
    parseCaptions('{"captions":[{"id":"a","past":7},{"id":"b"}]}').map(c => c.past ?? 0), [7, 0]);

const talk = parseCaptions('{"captions":[{"id":"talk","name":"Talk","source":"Firefox","text":"Um.","playing":true},{"id":"other","text":"Hi"}]}');
const off = new Map([['talk', 5000]]);
const said = withFarewell(talk, off, 1000, 'Captions are off.');
eq('a setup turned off says so in its own box and nothing else',
    said.map(c => [c.id, c.text, c.message, c.source]),
    [['talk', '', 'Captions are off.', 'Firefox'], ['other', 'Hi', '', '']]);
eq('the notice is a message box', bodyOf(said[0], undefined, 1000), {kind: 'message', text: 'Captions are off.'});
eq('it is said even when the daemon no longer lists the setup',
    withFarewell(talk.slice(1), off, 1000, 'Off.').map(c => [c.id, c.message]), [['other', ''], ['talk', 'Off.']]);
eq('titled as it was before the daemon dropped it',
    withFarewell([], new Map([['talk', 5000]]), 1000, 'Off.', new Map([['talk', talk[0]]])).map(c => [c.name, c.source]),
    [['Talk', 'Firefox']]);
eq('and when the farewell is over the setup is forgotten',
    [withFarewell(talk.slice(1), off, 5000, 'Off.').map(c => c.id), off.size], [['other'], 0]);
eq('the farewell lasts a few seconds', FAREWELL_MS >= 3000 && FAREWELL_MS <= 8000, true);

eq('Turn Off is always drawn, the X with the pointer near',
    [controlsShown({farewell: false, revealed: false, chips: 0}), controlsShown({farewell: false, revealed: true, chips: 2})],
    [{turnOff: true, close: false, chipBar: false}, {turnOff: true, close: true, chipBar: true}]);
eq('while the box says the captions are off neither is drawn, pointer near or not',
    [controlsShown({farewell: true, revealed: true, chips: 0}), controlsShown({farewell: true, revealed: false, chips: 0})],
    [{turnOff: false, close: false, chipBar: false}, {turnOff: false, close: false, chipBar: false}]);

System.exit(failures ? 1 : 0);
