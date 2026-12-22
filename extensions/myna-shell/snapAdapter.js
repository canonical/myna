// snapAdapter.js — everything the extension knows about the myna snap: the
// app the renderer runs as, its desktop entry, snapd's privileged launcher
// and what a daemon released before it said how it was packaged must be.
// Nothing else in the extension names a snap.

/** The launcher used for the packaged renderer, and the snap app it runs. */
export const SNAP_LAUNCHER = 'snap';
export const SNAP_APP = 'myna.hud';

/** The desktop entry the myna snap ships for the renderer. The snap `myna`
 * installs `snap/gui/hud.desktop` (hidden; its app command is `myna.hud`),
 * and snapd publishes it as `<snap>_<desktop-file-name>.desktop`. */
/** The variable snapd sets in a confined process. */
export const CONFINED_ENV = 'SNAP_NAME';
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

/** The packaging of a daemon that does not publish `Packaging`: every release
 * before it, which was always the snap. */
export function releasedDaemon() {
    return {
        kind: 'snap',
        hud: [SNAP_LAUNCHER, 'run', SNAP_APP],
    };
}

/** Whether snapd's privileged desktop launcher can start the renderer: the
 * Shell is confined (`SNAP_NAME` set), the renderer's desktop entry is
 * installed, and the Shell can type a window it does not own. */
export function privilegedLauncherAvailable({getenv, fileExists, canTypeForeignWindow}) {
    return getenv(CONFINED_ENV) !== null &&
        fileExists(`/var/lib/snapd/desktop/applications/${HUD_DESKTOP_ID}`) &&
        canTypeForeignWindow;
}
