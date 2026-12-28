// snapdWatch.test.js - reading snapd's answer, and asking a socket of our own.
//
//     gjs -m test/snapdWatch.test.js        (from extensions/myna-shell/)

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import System from 'system';

import {
    SnapdWatch, newestNotice, noticeRequest, pollSeconds, queryHeld, refreshHeld, request, restSeconds, waitNotice,
} from '../snapdWatch.js';

let failures = 0;
function check(name, cond) {
    if (cond)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

check('the poll is five minutes by default', pollSeconds(() => null) === 300);
check('a test can poll faster', pollSeconds(() => '5') === 5);
check('nonsense is the default', pollSeconds(() => 'soon') === 300 && pollSeconds(() => '0') === 300);

const reply = result => `HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n${JSON.stringify({result})}`;

check('the request names the snap', request('myna').startsWith('GET /v2/snaps/myna HTTP/1.0\r\n'));
check('a snap with a refresh held back is held',
    refreshHeld(reply({name: 'myna', 'refresh-inhibit': {'proceed-time': '2027-01-10T00:00:00Z'}})));
check('a snap with nothing held back is not', !refreshHeld(reply({name: 'myna'})));
check('a null inhibit is not', !refreshHeld(reply({'refresh-inhibit': null})));
check('an error body is not', !refreshHeld('HTTP/1.0 404 Not Found\r\n\r\n{"result":{"message":"no"}}'));
check('a truncated answer is not', !refreshHeld('HTTP/1.0 200 OK\r\n\r\n{"res'));
check('no answer is not', !refreshHeld(''));

const notices = list => reply(list.map(t => ({'last-repeated': t})));
check('the notice request waits for inhibitions',
    noticeRequest(null, 30).startsWith('GET /v2/notices?types=refresh-inhibit&timeout=30s HTTP/1.0\r\n'));
check('and only for later ones once it has seen one',
    noticeRequest('2026-12-28T15:00:00Z', 30).includes('&after=2026-12-28T15:00:00Z&timeout=30s '));
check('the newest notice is the one read',
    newestNotice(notices(['2026-12-28T14:00:00Z', '2026-12-28T15:00:00Z'])) === '2026-12-28T15:00:00Z');
check('no notice reads as null', newestNotice(reply([])) === null);
check('an answer that is not a list is undefined', newestNotice(reply({name: 'myna'})) === undefined);
check('a truncated answer is undefined', newestNotice('HTTP/1.0 200 OK\r\n\r\n{"res') === undefined);
check('no answer is undefined', newestNotice('') === undefined);
check('a failed wait rests 5 s, then longer, up to the poll',
    [0, 1, 2, 5, 6, 9].map(n => restSeconds(n, 300)).join() === '5,10,20,160,300,300');

// A snapd of our own on a socket in a temp dir.
const dir = GLib.dir_make_tmp('myna-snapd-XXXXXX');
const path = `${dir}/snapd.socket`;
let answer = reply({'refresh-inhibit': {'proceed-time': 'x'}});
// What the notices endpoint says, when it is not the same as the rest.
let noticeAnswer = null;
const service = new Gio.SocketService();
service.add_address(new Gio.UnixSocketAddress({path}), Gio.SocketType.STREAM,
    Gio.SocketProtocol.DEFAULT, null);
service.connect('incoming', (_s, connection) => {
    const input = new Gio.DataInputStream({base_stream: connection.get_input_stream()});
    input.read_until_async('\r\n\r\n', GLib.PRIORITY_DEFAULT, null, (src, res) => {
        const [text] = src.read_until_finish(res);
        const body = text.startsWith('GET /v2/notices') && noticeAnswer !== null ? noticeAnswer : answer;
        connection.get_output_stream().write_all(new TextEncoder().encode(body), null);
        connection.close(null);
    });
    return true;
});
service.start();

const loop = new GLib.MainLoop(null, false);
function ask(then) {
    queryHeld(path, 'myna', held => then(held));
}
ask(held => {
    check('a snapd that holds the refresh reads as held', held);
    answer = reply({name: 'myna'});
    ask(held2 => {
        check('and as not held once it lets go', !held2);
        queryHeld(`${dir}/absent.socket`, 'myna', held3 => {
            check('a socket nobody listens on reads as not held', !held3);
            answer = notices(['2026-12-28T15:00:00Z']);
            waitNotice(`${dir}/absent.socket`, null, 1, at => check('no snapd is undefined', at === undefined));
            waitNotice(path, null, 1, at => {
                check('a notice is waited for over the socket', at === '2026-12-28T15:00:00Z');
                answer = reply({'refresh-inhibit': {}});
                const changes = [];
                const watch = new SnapdWatch({
                    socketPath: path, seconds: 1, onChange: h => changes.push(h),
                });
                watch.start();
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 700, () => {
                    answer = reply({name: 'myna'});
                    return GLib.SOURCE_REMOVE;
                });
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 2500, () => {
                    watch.stop();
                    check('the watch says held, then not held, once each',
                        JSON.stringify(changes) === '[true,false]');
                    // A notice makes it ask at once, though its poll is far off.
                    answer = reply({name: 'myna'});
                    noticeAnswer = notices(['2026-12-28T16:00:00Z']);
                    const heard = [];
                    const quick = new SnapdWatch({
                        socketPath: path, seconds: 100, onChange: () => {}, onAnswer: h => heard.push(h),
                    });
                    quick.start();
                    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 1500, () => {
                        quick.stop();
                        check('a notice makes the watch ask again before its poll', heard.length >= 2);
                        loop.quit();
                        return GLib.SOURCE_REMOVE;
                    });
                    return GLib.SOURCE_REMOVE;
                });
            });
        });
    });
});
loop.run();
service.stop();
GLib.unlink(path);
GLib.rmdir(dir);

if (failures) {
    print(`${failures} failed`);
    System.exit(1);
}
