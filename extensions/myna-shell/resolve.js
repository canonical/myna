// resolve.js — PURE renderer-launch resolution (feature
// 004-gnome-shell-indicator, 2026-08-26 architecture revision; research
// R21/R27; contract extension.md XH2). No Shell/gi imports: the caller
// supplies the environment and an "is this executable?" predicate, so the
// order and the failure states are unit-testable headless
// (test/resolve.test.js).
//
// The host launches the renderer with no discovery protocol, on purpose:
//
//   1. `$MYNA_HUD_BINARY` — the developer override. An absolute path to a
//      build tree's binary (`…/target/debug/myna-hud`); when set and
//      executable it wins over everything, so a packaged snap can never
//      shadow the build under test.
//   2. The privileged desktop launcher — when the Shell itself is confined
//      (it runs inside a snap) and snapd's privileged launcher is
//      reachable. `snap run` cannot work there: snap-confine's
//      `setns(CLONE_NEWNS)` is denied by the seccomp filter the confined
//      caller inherited, so the child dies with "cannot join mount
//      namespace of pid 1". snapd's user-session launcher starts the same
//      desktop entry from outside the caller's sandbox instead. The
//      renderer is then identified by its sandboxed app id rather than by
//      `Meta.WaylandClient.owns_window()`, and stopped by activating its
//      `quit` action over the session bus (see host.js).
//   3. `snap run myna.hud` — the packaged command (R27/FR-027). The snap
//      exposes the renderer as the app `myna.hud`; it is launched THROUGH
//      `snap run`, not by exec'ing a path, so snap-confine sets up the
//      sandbox and passes the Wayland socket the child needs. (The dotted
//      `myna.hud` is the snap app name — `<snap>.<app>` — not a filesystem
//      path.)
//
// There is deliberately no bare `/usr/bin/myna-hud` fallback: the renderer
// ships in the snap, and a stray system binary would be an unconfined,
// unversioned surprise rather than a supported install.

/** The environment variable that overrides the launch entirely — an
 * absolute path to a locally built renderer. */
export const OVERRIDE_ENV = 'MYNA_HUD_BINARY';

/** The launcher used for the packaged renderer, and the snap app it runs. */
export const SNAP_LAUNCHER = 'snap';
export const SNAP_APP = 'myna.hud';

/** The desktop entry the myna snap ships for the renderer. The snap `myna`
 * installs `snap/gui/hud.desktop` (hidden; its app command is `myna.hud`),
 * and snapd publishes it as `<snap>_<desktop-file-name>.desktop`. */
export const HUD_DESKTOP_ID = 'myna_hud.desktop';

/** snapd's user-session privileged desktop launcher. The interface is
 * exported on the `io.snapcraft.Launcher` connection (usersession/userd),
 * at its own object path. `OpenDesktopEntry` starts the entry's
 * `X-Snap-Exec` through `systemd-run --user`, outside the caller's
 * confinement. */
export const LAUNCHER_BUS_NAME = 'io.snapcraft.Launcher';
export const LAUNCHER_PATH = '/io/snapcraft/PrivilegedDesktopLauncher';
export const LAUNCHER_INTERFACE = 'io.snapcraft.PrivilegedDesktopLauncher';
export const LAUNCHER_METHOD = 'OpenDesktopEntry';

/**
 * Resolve how to launch the renderer.
 *
 * @param {object} deps
 * @param {function(string): (string|null)} deps.getenv - environment lookup.
 * @param {function(string): boolean} deps.isExecutable - existence +
 *     executability predicate. Used for the override path and to confirm
 *     `snap` itself is present (looked up on `PATH` by the caller's
 *     predicate, or as `/usr/bin/snap`).
 * @param {boolean} [deps.privileged] - whether the caller can use snapd's
 *     privileged desktop launcher: it is confined, the renderer's desktop
 *     entry is installed, and the Shell can type a window it does not own
 *     (Mutter 17+). The host computes this from the live environment; the
 *     resolver only orders the choice.
 * @returns {{argv: (string[]|null), source: string}} the launch argv and
 *     where it came from (`'override'`, `'privileged'`, `'snap'`, or
 *     `'missing'`). `argv` is null for the privileged source (the caller
 *     makes a D-Bus call, not a spawn) and when nothing can be launched —
 *     the host then stays dormant and logs once, rather than throwing
 *     (XH2).
 */
export function resolveHudLaunch({getenv, isExecutable, privileged = false}) {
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
    // A confined Shell cannot `snap run` (the inherited seccomp filter
    // denies snap-confine's setns), so the renderer starts through snapd's
    // privileged launcher. The capability is the caller's to determine;
    // the resolver only says which of the two packaged paths it selects.
    if (privileged)
        return {argv: null, source: 'privileged'};
    // The packaged path: `snap run myna.hud`. We can only confirm the
    // launcher exists, not stat the confined app — but if `snap` is present
    // the snap is the supported install, and `snap run` reports its own
    // clean error if the app is absent (which the exit-watch treats as a
    // failed launch, XH3).
    if (isExecutable(SNAP_LAUNCHER) || isExecutable(`/usr/bin/${SNAP_LAUNCHER}`)) {
        return {argv: [SNAP_LAUNCHER, 'run', SNAP_APP], source: 'snap'};
    }
    return {argv: null, source: 'missing'};
}
