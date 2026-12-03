// announcement.test.js - which announcements the extension speaks.
//
//     gjs -m test/announcement.test.js        (from extensions/myna-shell/)

import System from 'system';

import {nextAnnouncement} from '../announcement.js';

let failures = 0;

function eq(name, actual, expected) {
    if (JSON.stringify(actual) === JSON.stringify(expected))
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}: got ${JSON.stringify(actual)}, want ${JSON.stringify(expected)}`);
    }
}

const said = (seq, text, file = false) => JSON.stringify({seq, text, file});

eq('a new announcement is spoken',
    nextAnnouncement(said(2, 'Still running Ask AI, 20 seconds'), 1),
    {seq: 2, text: 'Still running Ask AI, 20 seconds'});
eq('the same seq is not spoken twice',
    nextAnnouncement(said(2, 'Still running Ask AI'), 2), null);
eq('identical words with a new seq are spoken again',
    nextAnnouncement(said(3, 'Still running Ask AI'), 2),
    {seq: 3, text: 'Still running Ask AI'});
eq('the first one is spoken when none was seen',
    nextAnnouncement(said(1, 'Running Ask AI'), null),
    {seq: 1, text: 'Running Ask AI'});
eq('a file job is left to its own window but its seq is taken',
    nextAnnouncement(said(4, 'Transcribing', true), 3), {seq: 4, text: null});
eq('no property reads as nothing', nextAnnouncement('', 1), null);
eq('nonsense reads as nothing', nextAnnouncement('{', 1), null);
eq('a missing seq reads as nothing', nextAnnouncement('{"text":"x"}', 1), null);
eq('empty words are not spoken', nextAnnouncement(said(5, ''), 4), {seq: 5, text: null});

System.exit(failures ? 1 : 0);
