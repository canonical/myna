// snapdWatch.test.js - reading snapd's answer, and asking a socket of our own.
//
//     gjs -m test/snapdWatch.test.js        (from extensions/myna-shell/)

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import System from 'system';

import {SnapdWatch, pollSeconds, queryHeld, refreshHeld, request} from '../snapdWatch.js';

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

// A snapd of our own on a socket in a temp dir.
const dir = GLib.dir_make_tmp('myna-snapd-XXXXXX');
const path = `${dir}/snapd.socket`;
let answer = reply({'refresh-inhibit': {'proceed-time': 'x'}});
const service = new Gio.SocketService();
service.add_address(new Gio.UnixSocketAddress({path}), Gio.SocketType.STREAM,
    Gio.SocketProtocol.DEFAULT, null);
service.connect('incoming', (_s, connection) => {
    const input = new Gio.DataInputStream({base_stream: connection.get_input_stream()});
    input.read_until_async('\r\n\r\n', GLib.PRIORITY_DEFAULT, null, () => {
        connection.get_output_stream().write_all(new TextEncoder().encode(answer), null);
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
                loop.quit();
                return GLib.SOURCE_REMOVE;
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
