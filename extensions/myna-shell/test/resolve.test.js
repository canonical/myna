// resolve.test.js — GJS contract test for the renderer-launch resolution
// (feature 004-gnome-shell-indicator, 2026-08-26 architecture revision;
// contract extension.md XH2, FR-027). No Shell / no filesystem: the
// environment and the executability predicate are injected.
//
//     gjs -m test/resolve.test.js        (from extensions/myna-shell/)

import System from 'system';

import {
    NATIVE_BINARY,
    OVERRIDE_ENV,
    parsePackaging,
    resolveHudLaunch,
} from '../resolve.js';
import {
    HUD_DESKTOP_ID,
    SNAP_APP,
    SNAP_LAUNCHER,
    privilegedLauncherAvailable,
} from '../snapAdapter.js';

let failures = 0;

function check(name, condition) {
    if (condition)
        print(`ok   ${name}`);
    else {
        failures++;
        print(`FAIL ${name}`);
    }
}

function eq(name, actual, expected) {
    check(`${name} (got ${JSON.stringify(actual)})`, actual === expected);
}

function deepEq(name, actual, expected) {
    check(
        `${name} (got ${JSON.stringify(actual)})`,
        JSON.stringify(actual) === JSON.stringify(expected));
}

function fakes({env = {}, executable = []} = {}) {
    return {
        getenv: name => env[name] ?? null,
        isExecutable: path => executable.includes(path),
    };
}

// --- XH2: the packaged renderer is launched via `snap run myna.hud` ------

{
    const snap = resolveHudLaunch(fakes({executable: [SNAP_LAUNCHER]}));
    deepEq('XH2 the packaged renderer runs through snap',
        snap.argv, [SNAP_LAUNCHER, 'run', SNAP_APP]);
    eq('XH2 reported as the snap source', snap.source, 'snap');
    eq('XH2 the snap app is the dotted app name', SNAP_APP, 'myna.hud');

    // `snap` found by absolute path rather than on PATH also works.
    const snapAbs = resolveHudLaunch(fakes({executable: ['/usr/bin/snap']}));
    deepEq('XH2 snap resolved by absolute path too',
        snapAbs.argv, [SNAP_LAUNCHER, 'run', SNAP_APP]);
}

// --- XH2: the developer override outranks the packaged command -----------

{
    const override = resolveHudLaunch(fakes({
        env: {[OVERRIDE_ENV]: '/home/dev/target/debug/myna-hud'},
        executable: ['/home/dev/target/debug/myna-hud', SNAP_LAUNCHER],
    }));
    deepEq('XH2 the developer override outranks the snap',
        override.argv, ['/home/dev/target/debug/myna-hud']);
    eq('XH2 reported as an override', override.source, 'override');
}

// --- XH2: a confined Shell launches through snapd ------------------------

{
    const privileged = resolveHudLaunch({
        ...fakes({executable: [SNAP_LAUNCHER]}),
        privileged: true,
    });
    eq('XH2 a confined Shell launches through the privileged launcher',
        privileged.source, 'privileged');
    eq('XH2 the privileged source makes a D-Bus call, not a spawn',
        privileged.argv, null);
    eq('XH2 the renderer desktop entry is <snap>_<file>.desktop',
        HUD_DESKTOP_ID, 'myna_hud.desktop');

    // A developer build is unconfined: it is still started directly, so
    // the snap launcher can never shadow the tree under test.
    const override = resolveHudLaunch({
        ...fakes({
            env: {[OVERRIDE_ENV]: '/home/dev/target/debug/myna-hud'},
            executable: ['/home/dev/target/debug/myna-hud'],
        }),
        privileged: true,
    });
    eq('XH2 the developer override outranks the privileged launcher',
        override.source, 'override');

    // An unconfined Shell keeps the direct command even where `snap` is
    // installed: the launcher is only needed to escape a sandbox.
    const classic = resolveHudLaunch({
        ...fakes({executable: [SNAP_LAUNCHER]}),
        privileged: false,
    });
    eq('XH2 an unconfined Shell keeps the snap launcher', classic.source, 'snap');
}

// --- XH2: failure states are bounded, never exceptions -------------------

{
    const nothing = resolveHudLaunch(fakes({}));
    eq('XH2 nothing installed → no argv', nothing.argv, null);
    eq('XH2 nothing installed → reported missing', nothing.source, 'missing');

    // A set-but-broken override is a configuration error: it must NOT
    // silently fall back to the packaged snap the developer did not ask
    // for, or a stale snap would shadow the build under test.
    const brokenOverride = resolveHudLaunch(fakes({
        env: {[OVERRIDE_ENV]: '/nope/myna-hud'},
        executable: [SNAP_LAUNCHER],
    }));
    eq('XH2 a broken override does not silently fall back', brokenOverride.argv, null);
    eq('XH2 a broken override is reported missing', brokenOverride.source, 'missing');

    const emptyOverride = resolveHudLaunch(fakes({
        env: {[OVERRIDE_ENV]: ''},
        executable: [SNAP_LAUNCHER],
    }));
    deepEq('XH2 an empty override is ignored (unset semantics)',
        emptyOverride.argv, [SNAP_LAUNCHER, 'run', SNAP_APP]);
}

// --- The daemon's own packaging decides, never what is installed ---------

const NATIVE = parsePackaging('{"kind":"native"}');
const SNAP = parsePackaging('{"kind":"snap","portal_app_id":"snap.myna",' +
    '"hud":["snap","run","myna.hud"],"captions":["snap","run","myna.captions"]}');
const FLATPAK = parsePackaging('{"kind":"flatpak","portal_app_id":"org.x.Myna",' +
    '"hud":["flatpak","run","--command=myna-hud","org.x.Myna"]}');

{
    deepEq('a native daemon publishes no launcher', NATIVE, {kind: 'native', hud: []});
    const native = resolveHudLaunch({
        ...fakes({executable: [NATIVE_BINARY]}), packaging: NATIVE,
    });
    deepEq('a native daemon gets myna-hud from the path', native.argv, ['myna-hud']);
    eq('...reported as native', native.source, 'native');

    // The stray system binary and the snap launcher never shadow each other.
    const nativeBesideSnap = resolveHudLaunch({
        ...fakes({executable: [SNAP_LAUNCHER, NATIVE_BINARY]}), packaging: NATIVE,
    });
    deepEq('a native daemon never gets the snap launcher', nativeBesideSnap.argv, ['myna-hud']);
    const nativeNoBinary = resolveHudLaunch({
        ...fakes({executable: [SNAP_LAUNCHER]}), packaging: NATIVE,
    });
    eq('a native daemon with no myna-hud is missing, not snap',
        nativeNoBinary.source, 'missing');

    const snapBesideSystem = resolveHudLaunch({
        ...fakes({executable: [SNAP_LAUNCHER, NATIVE_BINARY]}), packaging: SNAP,
    });
    deepEq('a snap daemon gets its snap app despite a system myna-hud',
        snapBesideSystem.argv, ['snap', 'run', 'myna.hud']);
    eq('a snap daemon without snap is missing, not the system binary',
        resolveHudLaunch({...fakes({executable: [NATIVE_BINARY]}), packaging: SNAP}).source,
        'missing');

    const flatpak = resolveHudLaunch({
        ...fakes({executable: ['flatpak']}), packaging: FLATPAK,
    });
    deepEq('a flatpak daemon gets flatpak run', flatpak.argv,
        ['flatpak', 'run', '--command=myna-hud', 'org.x.Myna']);
    eq('...reported as flatpak', flatpak.source, 'flatpak');

    // The privileged launcher is a snap-to-snap route only.
    eq('a confined Shell never uses snapd for a native daemon',
        resolveHudLaunch({
            ...fakes({executable: [NATIVE_BINARY]}), packaging: NATIVE, privileged: true,
        }).source, 'native');
    eq('...but does for a snap daemon',
        resolveHudLaunch({
            ...fakes({executable: [SNAP_LAUNCHER]}), packaging: SNAP, privileged: true,
        }).source, 'privileged');

    // An override still wins over every packaging.
    deepEq('the override wins over a native daemon',
        resolveHudLaunch({
            ...fakes({env: {[OVERRIDE_ENV]: '/t/myna-hud'}, executable: ['/t/myna-hud']}),
            packaging: NATIVE,
        }).argv, ['/t/myna-hud']);
}

// --- A daemon that does not say is the released snap ---------------------

{
    for (const said of [null, '', 'not json', '{"kind":"nix"}', '[]', 'null'])
        eq(`${JSON.stringify(said)} is no packaging`, parsePackaging(said), null);
    deepEq('a released daemon (no property) runs the snap launcher',
        resolveHudLaunch({...fakes({executable: [SNAP_LAUNCHER]}), packaging: null}).argv,
        [SNAP_LAUNCHER, 'run', SNAP_APP]);
    deepEq('a malformed launcher list is dropped, not run',
        parsePackaging('{"kind":"native","hud":[1]}').hud, []);
}

// --- The privileged launcher needs a confined Shell, the entry, Mutter 17 -

{
    const entry = `/var/lib/snapd/desktop/applications/${HUD_DESKTOP_ID}`;
    const can = (env, files, type) => privilegedLauncherAvailable({
        getenv: name => env[name] ?? null,
        fileExists: path => files.includes(path),
        canTypeForeignWindow: type,
    });
    check('a confined Shell with the entry and Mutter 17 can',
        can({SNAP_NAME: 'x'}, [entry], true));
    check('an unconfined Shell cannot', !can({}, [entry], true));
    check('without the desktop entry it cannot', !can({SNAP_NAME: 'x'}, [], true));
    check('without Mutter 17 it cannot', !can({SNAP_NAME: 'x'}, [entry], false));
}

print(failures === 0 ? 'PASS resolve.test.js' : `FAIL resolve.test.js: ${failures} failure(s)`);
System.exit(failures === 0 ? 0 : 1);
