// resolve.js — PURE renderer-launch resolution (feature
// 004-gnome-shell-indicator, 2026-08-26 architecture revision; research
// R21/R27; contract extension.md XH2). No Shell/gi imports: the caller
// supplies the environment and an "is this executable?" predicate, so the
// order and the failure states are unit-testable headless
// (test/resolve.test.js).
//
// The host launches the renderer beside the daemon that is running, which
// says how it is packaged in its `Packaging` property (a daemon released
// before the property reads as the snap, snapAdapter.js):
//
//   1. `$MYNA_HUD_BINARY` — the developer override. An absolute path to a
//      build tree's binary (`…/target/debug/myna-hud`); when set and
//      executable it wins over everything, so a packaged daemon's renderer
//      can never shadow the build under test.
//   2. The privileged desktop launcher — a snap daemon, and the Shell itself
//      is confined (it runs inside a snap) with snapd's launcher reachable.
//      The caller determines the capability (host.js); see there for why
//      `snap run` cannot work from inside a snap.
//   3. The daemon's own launcher: the command its packaging publishes
//      (`snap run myna.hud`, `flatpak run --command=myna-hud ID`). A snap
//      daemon's renderer runs under `snap run` so it exits with the daemon
//      and never blocks a refresh; a system `myna-hud` never shadows it.
//   4. A native daemon (no published command): `myna-hud` on the `PATH`.
//      `snap` is never consulted for it.

import {releasedDaemon} from './snapAdapter.js';

/** The environment variable that overrides the launch entirely — an
 * absolute path to a locally built renderer. */
export const OVERRIDE_ENV = 'MYNA_HUD_BINARY';

/** The binary of a native install. */
export const NATIVE_BINARY = 'myna-hud';

const KINDS = ['snap', 'flatpak', 'native'];

/**
 * The daemon's `Packaging` property text as an object, or null when it is
 * absent or not one (the caller then assumes the released snap).
 *
 * @param {string|null} text
 * @returns {{kind: string, hud: string[]}|null}
 */
export function parsePackaging(text) {
    if (!text)
        return null;
    let parsed;
    try {
        parsed = JSON.parse(text);
    } catch (_e) {
        return null;
    }
    if (parsed === null || typeof parsed !== 'object' || !KINDS.includes(parsed.kind))
        return null;
    const hud = Array.isArray(parsed.hud) && parsed.hud.every(w => typeof w === 'string')
        ? parsed.hud : [];
    return {kind: parsed.kind, hud};
}

/**
 * Resolve how to launch the renderer.
 *
 * @param {object} deps
 * @param {function(string): (string|null)} deps.getenv - environment lookup.
 * @param {function(string): boolean} deps.isExecutable - existence +
 *     executability predicate. Used for the override path and to confirm
 *     `snap` itself is present (looked up on `PATH` by the caller's
 *     predicate, or as `/usr/bin/snap`).
 * @param {{kind: string, hud: string[]}|null} [deps.packaging] - what the
 *     daemon says (`parsePackaging`); null reads as the released snap.
 * @param {boolean} [deps.privileged] - whether the caller can use snapd's
 *     privileged desktop launcher: it is confined, the renderer's desktop
 *     entry is installed, and the Shell can type a window it does not own
 *     (Mutter 17+). The host computes this from the live environment; the
 *     resolver only orders the choice.
 * @returns {{argv: (string[]|null), source: string}} the launch argv and
 *     where it came from (`'override'`, `'privileged'`, the daemon's kind
 *     (`'snap'`, `'flatpak'`, `'native'`), or `'missing'`). `argv` is null
 *     for the privileged source (the caller makes a D-Bus call, not a spawn) and when nothing can be launched —
 *     the host then stays dormant and logs once, rather than throwing
 *     (XH2).
 */
export function resolveHudLaunch({getenv, isExecutable, privileged = false, packaging = null}) {
    const override = getenv(OVERRIDE_ENV);
    if (override !== null && override !== undefined && override !== '') {
        // An override that does not exist is a *configuration error*, not a
        // reason to silently fall back to the packaged snap the developer
        // did not ask for: report it missing so the host logs the path the
        // user actually set.
        return isExecutable(override)
            ? {argv: [override], source: 'override'}
            : {argv: null, source: 'missing'};
    }
    const daemon = packaging ?? releasedDaemon();
    // A confined Shell cannot `snap run` (the inherited seccomp filter
    // denies snap-confine's setns), so a snap daemon's renderer starts
    // through snapd's privileged launcher. The capability is the caller's to
    // determine; the resolver only orders the choice.
    if (privileged && daemon.kind === 'snap')
        return {argv: null, source: 'privileged'};
    if (daemon.hud.length > 0) {
        // We can only confirm the launcher exists, not stat the confined
        // app — it reports its own clean error if the app is absent (which
        // the exit-watch treats as a failed launch, XH3).
        const launcher = daemon.hud[0];
        return isExecutable(launcher) || isExecutable(`/usr/bin/${launcher}`)
            ? {argv: daemon.hud, source: daemon.kind}
            : {argv: null, source: 'missing'};
    }
    return isExecutable(NATIVE_BINARY)
        ? {argv: [NATIVE_BINARY], source: 'native'}
        : {argv: null, source: 'missing'};
}
