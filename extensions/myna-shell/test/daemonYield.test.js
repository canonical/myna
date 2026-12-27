// The daemon stepping aside for a held refresh: the same rules as
// client/myna-config/src/hud_host/daemon_yield.rs.
import GLib from 'gi://GLib';
import {COOL_MS, DaemonYield, GRACE_MS, STUCK_MS, UNIT, othersAlive, scanOthers} from '../daemonYield.js';

let failures = 0;
const ok = (cond, what) => {
    if (cond) {
        print(`ok - ${what}`);
    } else {
        print(`not ok - ${what}`);
        failures++;
    }
};
const held = {held: true, childrenGone: true, daemonUp: true};
const s = n => n * 1000;

{
    const y = new DaemonYield();
    ok(y.decide(s(1), {held: false, childrenGone: true, daemonUp: true}) === null, 'nothing held leaves the daemon');
    ok(y.decide(s(2), {...held, childrenGone: false}) === null, 'a renderer still up leaves it');
    ok(!y.aside, 'resident');
}
{
    const y = new DaemonYield();
    ok(y.decide(s(10), held) === 'stop', 'held and idle stops it');
    ok(y.aside, 'aside');
    ok(y.decide(s(15), {...held, daemonUp: false}) === null, 'not stopped twice');
    ok(y.decide(s(16), held) === null && !y.aside, 'the daemon coming back ends the wait');
}
{
    const y = new DaemonYield();
    y.decide(s(10), held);
    const gone = {held: false, childrenGone: true, daemonUp: false};
    ok(y.decide(s(20), gone) === null, 'hold let go: grace starts');
    ok(y.decide(s(20) + GRACE_MS - 1, gone) === null, 'snapd may be starting it');
    ok(y.decide(s(20) + GRACE_MS, gone) === 'start', 'started after the grace');
    ok(!y.aside, 'resident again');
}
{
    const y = new DaemonYield();
    y.decide(s(10), held);
    const down = {...held, daemonUp: false};
    ok(y.decide(s(10) + STUCK_MS - 1, down) === null, 'still waiting');
    ok(y.decide(s(10) + STUCK_MS, down) === 'start', 'a refresh that never comes: started');
    ok(y.decide(s(200), held) === null, 'resting');
    ok(y.decide(s(10) + STUCK_MS + COOL_MS, held) === null, 'the rest ends here');
    ok(y.decide(s(11) + STUCK_MS + COOL_MS, held) === 'stop', 'free to step aside again');
}
{
    const y = new DaemonYield();
    ok(y.decide(s(10), {...held, others: true}) === null && !y.aside, 'another app alive: the daemon stays');
    ok(y.decide(s(15), held) === 'stop', 'gone at the next look');
}
ok(!othersAlive([`/c/app.slice/${UNIT}/cgroup.procs`, '/c/app.slice/snap.other.x.service/cgroup.procs']),
    'the daemon and another snap are not others');
ok(othersAlive(['/c/app.slice/snap.myna.myna-9.scope/cgroup.procs']), 'a myna command with a process is');
{
    const root = GLib.dir_make_tmp('myna-cg-XXXXXX');
    const cgroup = (name, procs) => {
        const dir = GLib.build_filenamev([root, 'app.slice', name]);
        GLib.mkdir_with_parents(dir, 0o755);
        GLib.file_set_contents(GLib.build_filenamev([dir, 'cgroup.procs']), procs);
    };
    cgroup(UNIT, '100\n');
    cgroup('snap.myna.hud-1.scope', '');
    const loop = GLib.MainLoop.new(null, false);
    const answers = [];
    scanOthers(root, a => {
        answers.push(a);
        cgroup('snap.myna.myna-9.scope', '200\n');
        scanOthers(root, b => {
            answers.push(b);
            scanOthers(`${root}/missing`, c => {
                answers.push(c);
                loop.quit();
            });
        });
    });
    loop.run();
    ok(answers.join() === 'false,true,false', `scanning a tree: ${answers}`);
    GLib.spawn_command_line_sync(`rm -rf ${root}`);
}
if (failures > 0)
    imports.system.exit(1);
