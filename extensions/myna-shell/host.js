// host.js — the overlay host (feature 004-gnome-shell-indicator, 2026-08-26
// architecture revision; research R21/R27; contract extension.md
// XH1–XH12). The stateful glue that launches the standalone myna-hud
// renderer, adopts its window as a focus-safe overlay, positions it, and
// supervises it — everything that needs Shell/mutter APIs. The *rules* it
// obeys are the pure modules it composes:
//
//   resolve.js   — how to launch the renderer (override / the daemon's own
//                  packaging)
//   place.js     — where the overlay goes
//   respawn.js   — what to do when it exits
//
// This file is intentionally thin: it wires those decisions to
// Meta.WaylandClient, Meta.Window and the Shell's signals, and holds the
// live handles so disable() can tear everything down (XH7).

import Clutter from 'gi://Clutter';
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {computePlacement, placementChanged, shrinkWorkAreaForDock} from './place.js';
import {HoverFade} from './hoverFade.js';
import {initialState, planRestart} from './respawn.js';
import {readPackaging} from './daemonPackaging.js';
import {resolveHudLaunch} from './resolve.js';
import {SNAPD_SOCKET, SOCKET_ENV, SnapdWatch, pollSeconds} from './snapdWatch.js';
import {
    DaemonYield, FAST_POLL_SECONDS, UNIT as DAEMON_UNIT, cgroupRoot, scanOthers,
} from './daemonYield.js';
import {IDLE_EXIT_ENV, IDLE_EXIT_SECONDS, quitWhenIdle, wantsPill} from './idleExit.js';
import {
    HUD_DESKTOP_ID,
    LAUNCHER_BUS_NAME,
    LAUNCHER_INTERFACE,
    LAUNCHER_METHOD,
    LAUNCHER_PATH,
    privilegedLauncherAvailable,
} from './snapAdapter.js';
import {LaunchGuard} from './launchGuard.js';
import {ShutdownGuard} from './shutdownGuard.js';
import {DictationAnnouncer} from './announcer.js';
import {PillRegistration} from './registration.js';
import {configureTrustedWindow, getCursorTracker, launchTrustedClient} from './mutterCompat.js';

// Await the subprocess with a Cancellable instead of a bare callback, so
// disable() can cancel the wait rather than relying on a flag to ignore a
// late callback. Promisified once at module load (idempotent).
Gio._promisify(Gio.Subprocess.prototype, 'wait_async', 'wait_finish');

/** Actor opacity (0–255) the overlay fades to under the pointer — 20%, low
 * enough to read the text underneath, high enough to keep the pill legible. */
const HOVER_OPACITY = 51;

/** How long the fade in/out takes (ms). */
const HOVER_FADE_MS = 150;

/** The renderer's D-Bus name — the myna snap's `hud` slot. With the
 * privileged launcher there is no subprocess handle to await, so ownership
 * of this name is the liveness signal: the HUD is a singleton and holds the
 * name for as long as it runs. */
const RENDERER_BUS_NAME = 'com.canonical.Myna.Hud';

/** The renderer's sandboxed app id as Mutter derives it: the snap security
 * label `snap.myna.hud` with the `snap.` prefix stripped and dots replaced
 * by underscores. Mutter computes it in `meta_window_constructed` (from
 * `/proc/<pid>/attr/current`), before `window-created` fires, which is what
 * makes early dock-typing possible for a window the extension does not own
 * through `Meta.WaylandClient`. */
const RENDERER_SANDBOX_ID = 'myna_hud';

/** How long a privileged launch may take to own the renderer's name before
 * it counts as a failed attempt (the restart budget handles the rest). The
 * first launch after a snap revision change can take ~25 s while
 * snap-confine regenerates its system key, so this is deliberately above
 * that; a false timeout counts a failure and the retry adopts the renderer
 * once it owns its name. */
const LAUNCH_TIMEOUT_MS = 30000;

/** The renderer application's object path, where its GApplication exports
 * `org.gtk.Actions`. The extension stops a privileged renderer by activating
 * the `quit` action there: snapd owns the process and a confined Shell
 * cannot signal across snap labels. */
const RENDERER_ACTION_PATH = '/com/canonical/Myna/Hud';

/** How long disabling may wait for the renderer's name to vanish after the
 * quit action. Bounded: a renderer that predates the action stays put, and
 * the log below says so. */
const RENDERER_EXIT_TIMEOUT_MS = 2000;

/** Poll interval while waiting for that vanish (microseconds). */
const RENDERER_EXIT_POLL_US = 20000;

/** A GLib-style env predicate: the file exists and is executable, OR it is a
 * bare command name found on PATH (for `snap`). */
function isExecutable(path) {
    if (path.includes('/'))
        return GLib.file_test(path, GLib.FileTest.IS_EXECUTABLE);
    return GLib.find_program_in_path(path) !== null;
}

/**
 * Hosts exactly one renderer window as an overlay.
 *
 * @param {object} deps
 * @param {DictationProxy} deps.proxy - the shared daemon proxy whose
 *     `g-name-owner` drives the renderer's lifetime (XH14).
 * @param {function(): number} deps.resolveTargetMonitor - returns the index
 *     of the monitor the user is working on right now (see
 *     `chooseMonitorIndex`), or -1 when there is none. The host calls this
 *     once per adoption and holds the answer, so the pill does not hop
 *     between monitors mid-dictation as focus or the pointer move.
 * @param {function(number): (object|null)} deps.getWorkAreaForMonitor -
 *     returns that monitor's work area `{x, y, width, height}` (injected so
 *     the host is testable without a live Shell; the extension passes the
 *     real `Main.layoutManager.getWorkAreaForMonitor` wrapper).
 * @param {function(number): ({x: number, y: number, width: number, height: number}|null)} [deps.getDockReservedExtent]
 *     - returns the region reserved on that monitor by an overlay dock that
 *     claims no strut (dash-to-dock in auto-hide mode), or null when none.
 *     The host raises the pill above it so it is never covered when the dock
 *     slides out.
 * @param {function(string): void} [deps.log] - single-line logger.
 */
export class OverlayHost {
    constructor({
        proxy,
        resolveTargetMonitor,
        getWorkAreaForMonitor,
        getDockReservedExtent = () => null,
        log = msg => console.log(`[myna-shell] ${msg}`),
    }) {
        this._resolveTargetMonitor = resolveTargetMonitor;
        this._getWorkAreaForMonitor = getWorkAreaForMonitor;
        this._getDockReservedExtent = getDockReservedExtent;
        this._log = log;
        this._proxy = proxy;
        this._registration = new PillRegistration({proxy, log});

        this._client = null;         // Meta.WaylandClient
        this._subprocess = null;     // its GSubprocess (for force_exit)
        this._window = null;         // the adopted Meta.Window
        this._monitorIndex = -1;      // pinned for the adopted window's life
        this._restartState = initialState();
        this._dormant = false;

        // Signals are tracked with connectObject()/disconnectObject(): host-
        // lifetime signals (the map watch, the overview) use `this` as the
        // tracker owner and are dropped in disable(); window-scoped signals
        // (position/size/unmanaged) use a separate per-adoption token so
        // they can be dropped when a window unmanages at idle without
        // touching the host-lifetime ones.
        this._windowSignals = null;

        // Spawn-lifetime display signals (the window-created watch). A
        // separate token from `this` so the idle unmap (which drops the
        // `this`-keyed display signals in _onWindowUnmanaged) cannot take
        // the pre-map dock-typing watch down with it — a re-shown HUD must
        // be dock-typed before its *first* map again.
        this._spawnSignals = null;

        this._unwatchPresence = null;
        this._restartTimeoutId = 0;
        this._askedIdleExit = false;
        this._waitingForWork = false;
        this._refreshHeld = false;
        this._snapdWatch = null;
        this._daemonYield = new DaemonYield();
        this._fastPollId = 0;
        this._launchedAtMs = 0;
        this._announcer = null;

        // The pointer tracking behind the hover fade, and whether the pointer
        // is currently over the overlay. All of it lasts exactly as long as
        // an adopted window.
        this._cursorTracker = null;
        this._pointerPositionLaterId = 0;
        this._hover = new HoverFade({
            frame: () => this._window?.get_frame_rect() ?? null,
            pointer: () => this._cursorTracker.get_pointer()[0],
            fade: over => this._fadeOverlay(over),
        });

        // Cancels the current subprocess wait. A fresh Cancellable is made
        // for each spawn rather than cancelling() one (reset is discouraged
        // and error-prone once an operation has touched it); disable()
        // cancels whichever is current. _watchExit captures its own
        // instance, so a stale wait can never act on a newer generation's
        // cancellable.
        this._cancellable = null;

        // Privileged launch (confined Shell): `_privileged` is true for the
        // generation snapd starts on our behalf, `_rendererWatchId` follows
        // the renderer's D-Bus name (its only liveness signal when there is
        // no subprocess), and `_launchDeadlineId` bounds a launch that never
        // arrives.
        this._privileged = false;
        this._rendererOwned = false;
        this._rendererWatchId = 0;
        this._launchDeadlineId = 0;
        this._launchGuard = new LaunchGuard();
        // A renderer started once Mutter is shutting down crashes the Shell.
        this._shutdown = new ShutdownGuard(global.context);
        // The generation counter keeps a late async reply (ownership query,
        // launcher call) from acting on a later spawn.
        this._generation = 0;
        this._resolving = false;
    }

    /** Begin hosting: follow the daemon's presence and run the renderer for
     * exactly as long as it is there. The extension owns this object for one
     * enable/disable generation. */
    enable() {
        this._dormant = false;
        this._restartState = initialState();
        this._shutdown.watch();
        this._watchDaemon();
    }

    /** Terminate the renderer, drop the window, disconnect everything
     * (XH7). Safe to call when never enabled or already disabled. */
    disable() {
        this._shutdown.unwatch();
        this._unwatchDaemon();
        this._snapdWatch?.stop();
        this._snapdWatch = null;
        if (this._fastPollId) {
            GLib.source_remove(this._fastPollId);
            this._fastPollId = 0;
        }
        this._registration.unregister();
        this._stopRenderer();
    }

    // ── Daemon presence (XH14) ──────────────────────────────────────────

    /** Run the renderer for exactly as long as the daemon owns its name.
     *
     * The HUD draws one thing: what `com.canonical.Myna.Dictation` is doing.
     * With no daemon it is a process with nothing to render, and — being a
     * snap app rather than a snap service — one that `snap stop myna` cannot
     * reach and that snapd counts as "running apps", so it blocks every
     * install and refresh of the snap it belongs to.
     *
     * Presence is the shared proxy's `g-name-owner`, watched directly on the
     * very Gio.DBusProxy both the host and the announcer read — one proxy,
     * one source of truth. The proxy is created with DO_NOT_AUTO_START, so
     * watching never brings the daemon up.
     *
     * The proxy is built asynchronously, and an extension enabled after
     * startup (unlocking the screen re-enables them all) gets here in the
     * same main-loop iteration that started it — so attach through
     * whenReady() rather than assuming a live object.
     */
    _watchDaemon() {
        this._proxy.whenReady(() => {
            this._proxy.proxy.connectObject(
                'notify::g-name-owner',
                () => this._onDaemonOwnerChanged(),
                'g-properties-changed',
                () => this._onDaemonProperties(),
                this);
            this._unwatchPresence?.();
            this._unwatchPresence = this._proxy.watchPresence(
                () => this._onDaemonOwnerChanged());
            this._onDaemonOwnerChanged();
        });
    }

    _unwatchDaemon() {
        this._proxy.proxy?.disconnectObject(this);
        this._unwatchPresence?.();
        this._unwatchPresence = null;
    }

    _onDaemonOwnerChanged() {
        if (this._proxy.present)
            this._onDaemonAppeared();
        else
            this._onDaemonVanished();
    }

    _onDaemonAppeared() {
        if (this._subprocess || this._restartTimeoutId || this._privileged ||
            this._resolving) {
            this._log('daemon appeared; the renderer is already on its way ' +
                `(subprocess ${!!this._subprocess}, restart ${!!this._restartTimeoutId}, ` +
                `privileged ${this._privileged}, resolving ${this._resolving})`);
            return;
        }
        // A new daemon is a new incident history: the budget exists to stop a
        // crash loop, not to hold a grudge across restarts of the thing the
        // renderer talks to.
        this._dormant = false;
        this._waitingForWork = false;
        this._restartState = initialState();
        this._log('daemon appeared; starting the renderer');
        // Intent first: the renderer needs seconds to register itself, and
        // until something is registered the daemon shows a toast instead.
        this._registration.register();
        this._spawn();
    }

    _onDaemonVanished() {
        this._registration.forget();
        this._waitingForWork = false;
        if (!this._subprocess && !this._restartTimeoutId && !this._privileged &&
            !this._resolving)
            return;
        this._log('daemon vanished; stopping the renderer');
        this._stopRenderer();
    }

    /** Take the renderer down without counting it as an incident.
     *
     * Cancelling the wait first is what makes it expected: `_watchExit` skips
     * `_onRendererExited` on a cancelled wait, so the kill below schedules no
     * respawn (XH3's "the host asked it to stop").
     */
    _stopRenderer() {
        this._cancelPendingRestart();
        this._generation++;
        this._resolving = false;
        this._launchGuard.cancel();

        // A privileged renderer is snapd's process, so the Shell cannot
        // signal it across snap labels. Activating the renderer's `quit`
        // action is the cooperative shutdown; wait for its name to vanish so
        // a disable is deterministic rather than "it will exit eventually".
        if (this._privileged && this._rendererNameOwnedSync()) {
            this._quitRenderer();
            this._waitForRendererExit();
        }

        this._unwatchRendererName();
        this._disarmLaunchDeadline();
        this._privileged = false;
        this._cancellable?.cancel();
        this._cancellable = null;

        this._stopHoverWatch();

        // Return the actor to the window group before we drop the window, so
        // it is never orphaned above the overview.
        this._raiseAboveOverview(false);

        // Meta.WaylandClient has no destroy() in either supported API
        // generation, so terminating the subprocess stops the renderer and
        // reaps its window. force_exit is a hard kill — the renderer is a HUD
        // with no unsaved state, and SIGTERM would only delay teardown. A
        // privileged renderer has no subprocess: the quit action above asked
        // it to exit, and the wait bounded the handover.
        try {
            this._subprocess?.force_exit();
        } catch (e) {
            logError(e, '[myna-shell] error terminating renderer');
        }

        // Drop every tracked signal: the ones keyed on `this` (map watch,
        // overview, monitors), the spawn-lifetime window-created watch, and
        // the window-scoped ones keyed on the per-adoption token. `_spawn()`
        // reconnects what it needs, so none of these outlive the process they
        // were watching for.
        global.window_manager.disconnectObject(this);
        Main.overview.disconnectObject(this);
        global.display.disconnectObject(this);
        global.backend.get_monitor_manager().disconnectObject(this);
        this._disconnectWindowSignals();
        this._disconnectSpawnSignals();

        this._subprocess = null;
        this._client = null;
        this._window = null;
        this._announcer?.disable();
        this._announcer = null;
    }

    /** No renderer will come: stay dormant and withdraw the pill's
     * registration, so the daemon's toast is the fallback again. */
    _giveUp() {
        this._dormant = true;
        this._registration.unregister();
    }

    /** Whether the host has given up after exhausting the restart budget
     * (XH3). Exposed for the extension's presence/logging. */
    get dormant() {
        return this._dormant;
    }

    /** Recompute placement now (e.g. the dock's reserved extent changed). */
    positionNow() {
        this._position();
    }

    // ── Launch ──────────────────────────────────────────────────────────

    /** Start the renderer the daemon that owns the name now asks for.
     *
     * The packaging comes from the daemon itself (daemonPackaging.js); a
     * daemon without the property reads as the released snap. */
    _spawn() {
        const generation = this._generation;
        this._resolving = true;
        readPackaging(this._proxy.proxy, packaging => {
            if (generation !== this._generation)
                return;
            this._resolving = false;
            if (!this._proxy.present)
                return;
            this._launch(packaging);
        });
    }

    _launch(packaging) {
        if (this._shutdown.down) {
            this._log('the Shell is shutting down; not starting the renderer');
            return;
        }
        const launch = resolveHudLaunch({
            getenv: GLib.getenv,
            isExecutable,
            privileged: this._canUsePrivilegedLauncher(),
            packaging,
        });

        if (launch.source === 'privileged') {
            this._spawnPrivileged();
            return;
        }
        // A snap's renderer is what snapd can hold a refresh of; a test says so
        // by naming a stand-in snapd.
        if (launch.source === 'snap' || GLib.getenv(SOCKET_ENV))
            this._watchSnapd();

        if (launch.argv === null) {
            this._log(
                `renderer not found (${launch.source}); staying dormant — ` +
                `set ${'MYNA_HUD_BINARY'} or install the matching myna package`);
            this._giveUp();
            return;
        }

        // Mutter 14-16 creates a trusted client, then launches through
        // client.spawnv(). Mutter 17+ combines those steps in
        // new_subprocess(). Both paths create the private Wayland socket
        // required for owns_window() to identify the renderer.
        let client, subprocess;
        try {
            const launcher = new Gio.SubprocessLauncher({
                flags: Gio.SubprocessFlags.NONE,
            });
            // Resident, unless snapd is holding a refresh of the snap for the
            // renderer: then it quits at its next hidden moment and is
            // started again when the daemon has something to show.
            this._askedIdleExit = this._refreshHeld;
            if (this._askedIdleExit)
                launcher.setenv(IDLE_EXIT_ENV, String(IDLE_EXIT_SECONDS), true);
            ({client, subprocess} = launchTrustedClient({
                WaylandClient: Meta.WaylandClient,
                context: global.context,
                display: global.display,
                launcher,
                argv: launch.argv,
            }));
        } catch (e) {
            logError(e, `[myna-shell] failed to launch renderer (${launch.source})`);
            this._scheduleRestart(/* expected= */ false, /* uptimeMs= */ 0);
            return;
        }

        if (!subprocess) {
            this._log(`failed to launch renderer (${launch.source}); staying dormant`);
            this._giveUp();
            return;
        }

        this._privileged = false;
        this._client = client;
        this._subprocess = subprocess;
        this._launchedAtMs = GLib.get_monotonic_time() / 1000;
        this._log(`launched renderer via ${launch.source}: ${launch.argv.join(' ')}`);
        this._connectAdoptionSignals();

        // Watch the subprocess so an exit drives the respawn policy. A fresh
        // Cancellable per spawn, captured by this wait: disable() cancels
        // whatever is current, and _watchExit checks the very instance it was
        // handed — so a superseded wait never confuses the current one.
        const cancellable = new Gio.Cancellable();
        this._cancellable = cancellable;
        this._watchExit(this._subprocess, cancellable);
    }

    /** Whether snapd's privileged desktop launcher can start the renderer.
     *
     * `snap run` from inside a snap is a dead end: the app profile may allow
     * the `snap-confine` exec (the desktop-launch interface), but the
     * seccomp filter the caller inherited is carried into snap-confine
     * across exec, and `setns(CLONE_NEWNS)` is not in it — snap-confine
     * dies with "cannot join mount namespace of pid 1". snapd's user-session
     * privileged launcher starts the renderer's desktop entry from outside
     * the sandbox instead.
     *
     * The capability needs: a confined Shell (`SNAP_NAME` set), the
     * renderer's desktop entry installed by the myna snap, and the
     * window-side type API (Mutter 17+), because adoption of a window we did
     * not spawn goes through `get_sandboxed_app_id()`. */
    _canUsePrivilegedLauncher() {
        return privilegedLauncherAvailable({
            getenv: GLib.getenv,
            fileExists: path => GLib.file_test(path, GLib.FileTest.EXISTS),
            canTypeForeignWindow: typeof Meta.Window.prototype.set_type === 'function',
        });
    }

    /** Start the renderer through snapd, and supervise it by its name.
     *
     * snapd, not the Shell, owns the process, so there is no subprocess to
     * await: the renderer's D-Bus name (`com.canonical.Myna.Hud`) is the
     * liveness signal, and its window is identified by sandboxed app id. A
     * renderer still running from a previous dictation is reused rather
     * than duplicated — it is a singleton. */
    _spawnPrivileged() {
        this._privileged = true;
        this._client = null;
        this._subprocess = null;
        this._launchedAtMs = GLib.get_monotonic_time() / 1000;
        this._disarmLaunchDeadline();

        const generation = ++this._generation;

        // Arm before the reuse decision: NameHasOwner can report an owner
        // that exits before the watcher's first state report (which reports
        // "no owner" and is ignored by design). Only an owner the watcher
        // actually saw disarms the guard, so that race still relaunches.
        this._launchGuard.arm();
        this._watchRendererName();
        this._connectAdoptionSignals();
        this._adoptExistingRendererWindow();
        this._armLaunchDeadline();

        this._queryRendererOwnership(owned => {
            if (generation !== this._generation || !this._privileged)
                return;
            if (owned) {
                // A renderer from an earlier dictation (or one still
                // starting) is reused. The watcher confirms it and disarms
                // the guard; if it vanished in the meantime the deadline
                // relaunches.
                this._log('renderer already running; reusing it');
                return;
            }
            this._log(
                `launching renderer via the privileged desktop launcher ` +
                `(${HUD_DESKTOP_ID})`);
            this._openDesktopEntry(generation);
        });
    }

    /** Ask the session bus whether the renderer currently owns its name.
     * Asynchronous: this runs on the Shell's main loop. */
    _queryRendererOwnership(callback) {
        Gio.DBus.session.call(
            'org.freedesktop.DBus',
            '/org/freedesktop/DBus',
            'org.freedesktop.DBus',
            'NameHasOwner',
            new GLib.Variant('(s)', [RENDERER_BUS_NAME]),
            null,
            Gio.DBusCallFlags.NONE,
            1000,
            null,
            (conn, res) => {
                let owned = false;
                try {
                    owned = conn.call_finish(res)?.deepUnpack()[0] === true;
                } catch (e) {
                    this._log(`cannot query the renderer name: ${e.message ?? e}`);
                }
                callback(owned);
            });
    }

    /** Ask snapd's user-session launcher to start the renderer's desktop
     * entry. The reply only means the request was accepted; the name watch
     * and the launch deadline decide whether the renderer arrived. */
    _openDesktopEntry(generation) {
        const cancellable = new Gio.Cancellable();
        this._cancellable = cancellable;
        Gio.DBus.session.call(
            LAUNCHER_BUS_NAME,
            LAUNCHER_PATH,
            LAUNCHER_INTERFACE,
            LAUNCHER_METHOD,
            new GLib.Variant('(s)', [HUD_DESKTOP_ID]),
            null,
            Gio.DBusCallFlags.NONE,
            -1,
            cancellable,
            (conn, res) => {
                if (this._cancellable !== cancellable ||
                    generation !== this._generation)
                    return;
                try {
                    conn.call_finish(res);
                } catch (e) {
                    if (cancellable.is_cancelled())
                        return;
                    this._log(`privileged launcher failed: ${e.message ?? e}`);
                    if (this._privileged)
                        this._onRendererExited();
                }
            });
    }

    /** Ask a privileged renderer to quit: `org.gtk.Actions.Activate` of its
     * `quit` action. snapd owns the process, so this is the only shutdown
     * the confined Shell can give it. */
    _quitRenderer() {
        Gio.DBus.session.call(
            RENDERER_BUS_NAME,
            RENDERER_ACTION_PATH,
            'org.gtk.Actions',
            'Activate',
            new GLib.Variant('(sava{sv})', ['quit', [], {}]),
            null,
            Gio.DBusCallFlags.NONE,
            1000,
            null,
            (conn, res) => {
                try {
                    conn.call_finish(res);
                } catch (e) {
                    this._log(`renderer quit failed: ${e.message ?? e}`);
                }
            });
    }

    /** Bounded wait for the renderer's name to vanish after the quit action.
     * Blocking on purpose: disable() has to leave no snapd-owned renderer
     * behind, and the name is the only completion signal that crosses the
     * snap boundary. */
    _waitForRendererExit() {
        if (!this._privileged || !this._rendererNameOwnedSync())
            return;
        const deadline = GLib.get_monotonic_time() / 1000 + RENDERER_EXIT_TIMEOUT_MS;
        while (GLib.get_monotonic_time() / 1000 < deadline) {
            if (!this._rendererNameOwnedSync())
                return;
            GLib.usleep(RENDERER_EXIT_POLL_US);
        }
        this._log('renderer did not exit after the quit action');
    }

    _rendererNameOwnedSync() {
        try {
            const reply = Gio.DBus.session.call_sync(
                'org.freedesktop.DBus',
                '/org/freedesktop/DBus',
                'org.freedesktop.DBus',
                'NameHasOwner',
                new GLib.Variant('(s)', [RENDERER_BUS_NAME]),
                null,
                Gio.DBusCallFlags.NONE,
                250,
                null);
            return reply?.deepUnpack()[0] === true;
        } catch {
            return false;
        }
    }

    _watchRendererName() {
        this._unwatchRendererName();
        this._rendererWatchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            RENDERER_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => {
                this._rendererOwned = true;
                this._launchGuard.owned();
                this._disarmLaunchDeadline();
            },
            () => {
                // `g_bus_watch_name` also reports the *initial* "no owner"
                // state through this callback. Only a name we saw owned can
                // go away; otherwise every spawn would count as a failure
                // the instant it started. The guard is told so the launch
                // deadline stays armed for the NameHasOwner-then-exit race.
                if (!this._rendererOwned) {
                    this._launchGuard.initialNoOwner();
                    return;
                }
                this._rendererOwned = false;
                // An unwatch (disable, daemon gone) zeroes the id before any
                // late callback can run, so only a live generation supervises.
                if (!this._rendererWatchId || !this._privileged)
                    return;
                this._log('renderer went away; supervising');
                this._onRendererExited();
            });
    }

    _unwatchRendererName() {
        if (this._rendererWatchId) {
            Gio.bus_unwatch_name(this._rendererWatchId);
            this._rendererWatchId = 0;
        }
        this._rendererOwned = false;
    }

    _armLaunchDeadline() {
        this._disarmLaunchDeadline();
        this._launchDeadlineId = GLib.timeout_add(
            GLib.PRIORITY_DEFAULT, LAUNCH_TIMEOUT_MS, () => {
                this._launchDeadlineId = 0;
                if (!this._privileged || this._dormant)
                    return GLib.SOURCE_REMOVE;
                if (!this._launchGuard.expired())
                    return GLib.SOURCE_REMOVE;
                this._log('renderer did not start within the launch timeout');
                this._onRendererExited();
                return GLib.SOURCE_REMOVE;
            });
    }

    _disarmLaunchDeadline() {
        if (this._launchDeadlineId) {
            GLib.source_remove(this._launchDeadlineId);
            this._launchDeadlineId = 0;
        }
    }

    /** Adopt a renderer window that already mapped before this generation
     * connected its signals (e.g. the extension re-enabled mid-dictation
     * while the singleton renderer was running). */
    _adoptExistingRendererWindow() {
        for (const actor of global.get_window_actors()) {
            const window = actor.get_meta_window();
            if (window && this._ownsWindow(window)) {
                this._onWindowMapped(window);
                return;
            }
        }
    }

    /** Connect the adoption watches shared by both launch paths.
     *
     * Adopt the window on MAP, not on `window-created`. window-created
     * fires before the surface is committed, when owns_window() cannot yet
     * match reliably; the window_manager `map` signal fires once the actor
     * exists, which is what DIN (desktop-icons-ng) uses. It also handles the
     * renderer hiding at idle and re-showing: every re-map re-checks
     * ownership, so a window that unmaps and maps again is re-adopted rather
     * than missed. */
    _connectAdoptionSignals() {
        global.window_manager.connectObject(
            'map',
            (_wm, actor) => this._onWindowMapped(actor.get_meta_window()),
            GObject.ConnectFlags.AFTER,
            this);

        // Dock-type the window at CREATION, not at map. Mutter's focus-on-map
        // decision (window_state_on_map, src/core/window.c) reads the window
        // type before the shell's `map` signal fires — so typing it in the
        // map handler is too late, and the first map steals focus while the
        // window is still NORMAL (XH10, 2026-09-01). window-created fires
        // before the first commit, so the window is already DOCK when that
        // decision runs; the map handler re-asserts and positions. Dedicated
        // spawn-lifetime tracker: the idle unmap/remap drops the `this`-keyed
        // display signals, and the re-shown window must be dock-typed before
        // its own first map again.
        this._spawnSignals = {};
        global.display.connectObject(
            'window-created',
            (_display, window) => this._onWindowCreated(window),
            this._spawnSignals);
    }

    async _watchExit(subprocess, cancellable) {
        if (!subprocess)
            return;
        try {
            await subprocess.wait_async(cancellable);
        } catch (e) {
            // A cancelled wait is the disable() path, not a failure. Anything
            // else is a genuine error worth surfacing.
            if (!e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                logError(e, '[myna-shell] error awaiting renderer exit');
            return;
        }
        // Any exit — clean or not — is unexpected while still enabled, and
        // drives the respawn policy. Once cancelled, disable() terminated the
        // renderer itself, so it is not an incident.
        if (!cancellable.is_cancelled())
            this._onRendererExited(quitWhenIdle(subprocess, this._askedIdleExit));
    }

    // ── Adoption (XH4) ──────────────────────────────────────────────────

    /** Whether `window` belongs to our renderer. The host only exists under
     * Wayland (see extension.js), so the window is a Wayland surface and
     * `owns_window()` is guaranteed not to throw.
     *
     * With the privileged launcher there is no trusted `Meta.WaylandClient`
     * to ask: snapd started the renderer, so its window is matched by
     * sandboxed app id, which Mutter computes from the client's security
     * label before `window-created` fires. */
    _ownsWindow(window) {
        if (this._client)
            return this._client.owns_window(window);
        if (!this._privileged)
            return false;
        return window.get_sandboxed_app_id?.() === RENDERER_SANDBOX_ID;
    }

    /** Dock-type our renderer's window before its first map, so mutter's
     * focus-on-map decision sees DOCK and refuses focus. The map handler
     * (`_onWindowMapped`) still does the real adoption — placement, the
     * overview lift, supervision signals — and re-asserts the overlay.
     * One window per renderer (XH4): a second window from the same client
     * (a lab window, a dialog) is not dock-typed either. */
    _onWindowCreated(window) {
        if (this._window || !this._ownsWindow(window))
            return;
        try {
            configureTrustedWindow({
                client: this._client,
                window,
                dockType: Meta.WindowType.DOCK,
            });
        } catch (e) {
            logError(e, '[myna-shell] error dock-typing overlay window at creation');
        }
    }

    _onWindowMapped(window) {
        // Already tracking this exact window — a spurious re-map of the one
        // we hold. Re-assert the overlay treatment (mutter can reset some of
        // it) and reposition, but do not re-run the one-time wiring.
        if (window === this._window) {
            this._makeOverlay(window);
            this._position();
            return;
        }
        // A window is already adopted and this is a different one: on Wayland
        // a GTK hide/show at idle destroys and recreates the surface, so the
        // remapped HUD is a NEW Meta.Window. We must only skip *additional*
        // windows of an already-live one — but the old one is unmanaged when
        // its surface is destroyed (see _adopt), which clears this._window,
        // so reaching here with this._window set means a genuine second
        // window (a dialog), not the re-mapped HUD.
        if (this._window || !this._ownsWindow(window))
            return;

        this._adopt(window);
    }

    _adopt(window) {
        this._window = window;
        // Pin the monitor now, while the window that had focus when
        // dictation started still has it. Held for this window's life so the
        // pill cannot hop monitors mid-utterance as focus or the pointer
        // move; the idle unmap clears it, so the next dictation re-targets.
        this._monitorIndex = this._resolveTargetMonitor();
        this._log(`adopted renderer window (monitor ${this._monitorIndex})`);
        // Announcer lives exactly as long as the adopted window — no window,
        // no a11y speech (passive, no RegisterClient).
        if (!this._announcer) {
            this._announcer = new DictationAnnouncer({
                proxy: this._proxy,
                log: this._log,
            });
            this._announcer.enable();
        }
        this._makeOverlay(window);
        this._connectOverview();
        this._startHoverWatch();

        // Window-scoped signals, keyed on a fresh per-adoption token so they
        // can be dropped when this window unmanages at idle without touching
        // the host-lifetime signals. `unmanaged` clears our tracking so the
        // fresh window that maps on the next non-idle state is adopted rather
        // than rejected as a "second window" — the never-track-loss across
        // the idle unmap/remap. `size-changed`/`position-changed` recentre
        // the pill as its content changes (idle→active, wrapping errors).
        this._windowSignals = {};
        window.connectObject(
            'unmanaged', () => this._onWindowUnmanaged(window),
            'size-changed', () => this._onWindowMoved(),
            'position-changed', () => this._onWindowMoved(),
            this._windowSignals);

        // Layout changes that move the target, keyed on `this` (host
        // lifetime — they outlive any single adopted window).
        global.display.connectObject(
            'workareas-changed', () => this._position(), this);
        const monitorManager = global.backend.get_monitor_manager?.();
        monitorManager?.connectObject(
            'monitors-changed', () => this._onMonitorsChanged(), this);

        this._position();
        this._queuePointerPositionUpdate();
    }

    _onWindowMoved() {
        this._position();
        this._queuePointerPositionUpdate();
    }

    _onWindowUnmanaged(window) {
        if (window !== this._window)
            return;
        this._disconnectOverview();
        this._stopHoverWatch();
        this._disconnectWindowSignals();
        global.display.disconnectObject(this);
        global.backend.get_monitor_manager().disconnectObject(this);
        this._window = null;
        this._monitorIndex = -1;
        this._announcer?.disable();
        this._announcer = null;
        // The renderer is still running (this is an idle hide, not an exit);
        // the next non-idle state maps a fresh window that _onWindowMapped
        // adopts.
    }

    /** Drop the window-scoped signals (position/size/unmanaged). */
    _disconnectWindowSignals() {
        if (this._windowSignals) {
            this._window?.disconnectObject(this._windowSignals);
            this._windowSignals = null;
        }
    }

    /** Drop the spawn-lifetime window-created watch. */
    _disconnectSpawnSignals() {
        if (this._spawnSignals) {
            global.display.disconnectObject(this._spawnSignals);
            this._spawnSignals = null;
        }
    }

    /** Dock-typed, hidden from the window list, on all workspaces, above
     * normal windows, and never focused on map (XH10). */
    _makeOverlay(window) {
        try {
            configureTrustedWindow({
                client: this._client,
                window,
                dockType: Meta.WindowType.DOCK,
            });
            window.stick();            // all workspaces
            window.make_above();       // above normal windows
        } catch (e) {
            logError(e, '[myna-shell] error configuring overlay window');
        }
    }

    /** Keep the overlay visible when the overview opens.
     *
     * The overview hides ordinary compositor windows (ours included) behind
     * its own UI. A dictation indicator must persist there — you may open the
     * overview mid-session to find a window — so the window's actor is
     * reparented into `Main.layoutManager.uiGroup`, which draws above the
     * overview, for the duration the overview is showing, then returned to
     * the window group. This is the mechanism docks use for the same need.
     */
    _connectOverview() {
        Main.overview.connectObject(
            'showing', () => this._raiseAboveOverview(true),
            'hidden', () => this._raiseAboveOverview(false),
            this);
        // If enabled while the overview is already open, apply immediately.
        if (Main.overview.visible)
            this._raiseAboveOverview(true);
    }

    _raiseAboveOverview(above) {
        const actor = this._window?.get_compositor_private();
        if (!actor)
            return;
        try {
            const parent = actor.get_parent();
            const target = above ? Main.layoutManager.uiGroup : global.window_group;
            if (parent === target)
                return;
            parent?.remove_child(actor);
            target.add_child(actor);
            if (above)
                Main.layoutManager.uiGroup.set_child_above_sibling(actor, null);
        } catch (e) {
            logError(e, '[myna-shell] error raising overlay over the overview');
        }
    }

    _disconnectOverview() {
        Main.overview.disconnectObject(this);
    }

    // ── Hover fade ─────────────────────────────────────────────

    /** Fade the overlay down while the pointer is over it, so it never masks
     * the window being dictated into. The renderer cannot do this itself: its
     * surface declares an empty input region (R22), so it receives no
     * enter/leave events at all.
     *
     * Track `Meta.CursorTracker`'s `position-invalidated` signal rather than
     * polling: GNOME Shell 51 removed `ui/pointerWatcher.js`, and this is the
     * strategy its own magnifier moved to. Updates are queued for
     * `Meta.LaterType.BEFORE_REDRAW` so several pointer changes within one
     * frame coalesce into a single hit-test. The pointer is tested again
     * whenever the window is placed or resized, never at adoption itself:
     * the window is then at 0,0, under a pointer resting in that corner. */
    _startHoverWatch() {
        this._stopHoverWatch();
        this._cursorTracker = getCursorTracker({
            backend: global.backend,
            display: global.display,
            CursorTracker: Meta.CursorTracker,
        });
        this._cursorTracker.connectObject(
            'position-invalidated',
            () => this._queuePointerPositionUpdate(),
            this);
    }

    _stopHoverWatch() {
        this._cursorTracker?.disconnectObject(this);
        if (this._pointerPositionLaterId) {
            global.compositor.get_laters().remove(this._pointerPositionLaterId);
            this._pointerPositionLaterId = 0;
        }
        this._cursorTracker = null;
        this._hover.reset();
    }

    _queuePointerPositionUpdate() {
        if (this._pointerPositionLaterId)
            return;
        this._pointerPositionLaterId = global.compositor.get_laters().add(
            Meta.LaterType.BEFORE_REDRAW, () => {
                this._pointerPositionLaterId = 0;
                this._updatePointerPosition();
                return GLib.SOURCE_REMOVE;
            });
    }

    _updatePointerPosition() {
        if (this._window && this._cursorTracker)
            this._hover.refresh();
    }

    _fadeOverlay(over) {
        const actor = this._window?.get_compositor_private();
        if (!actor)
            return;
        actor.ease({
            opacity: over ? HOVER_OPACITY : 255,
            duration: HOVER_FADE_MS,
            mode: Clutter.AnimationMode.EASE_OUT_QUAD,
        });
    }

    // ── Positioning (XH1) ───────────────────────────────────────────────

    /** A display was plugged, unplugged or rearranged: the pinned index may
     * name a monitor that is gone, or one whose geometry moved out from
     * under us, so re-target before repositioning. */
    _onMonitorsChanged() {
        this._monitorIndex = this._resolveTargetMonitor();
        this._position();
    }

    /** The pill's frame as {x, y, width, height}, or null while hidden. */
    get pillRect() {
        const frame = this._window?.get_frame_rect();
        return frame
            ? {x: frame.x, y: frame.y, width: frame.width, height: frame.height}
            : null;
    }

    _position() {
        if (!this._window || this._positioning)
            return;
        // Normally pinned at adoption; -1 only if the monitor was unknown
        // then (no focus, no pointer, no primary), so try again.
        if (this._monitorIndex < 0)
            this._monitorIndex = this._resolveTargetMonitor();
        if (this._monitorIndex < 0)
            return;

        let workArea = this._getWorkAreaForMonitor(this._monitorIndex);
        if (!workArea)
            return;

        // If an overlay dock (no strut, so not reflected in the work area)
        // reserves the bottom of this monitor, raise the placement above it:
        // a pill sitting at the work area's bottom edge would be covered the
        // moment the dock slides out.
        workArea = shrinkWorkAreaForDock(
            workArea, this._getDockReservedExtent(this._monitorIndex),
            St.Side.BOTTOM);

        const frame = this._window.get_frame_rect();
        const target = computePlacement(
            workArea, {width: frame.width, height: frame.height});
        const current = {x: frame.x, y: frame.y};
        if (!placementChanged(current, target))
            return;

        // Anti-feedback: our own move fires size/position signals, which
        // would re-enter _position(). A guard flag is enough now that the
        // handlers are owner-tracked (previously we disconnected/reconnected
        // them around the move).
        this._positioning = true;
        try {
            this._window.move_frame(false, target.x, target.y);
        } catch (e) {
            logError(e, '[myna-shell] error positioning overlay window');
        } finally {
            this._positioning = false;
        }
    }

    // ── Supervision (XH3) ───────────────────────────────────────────────

    /** Any renderer exit while the host is still enabled — clean OR crashing
     * — is unexpected and drives the respawn policy (XH3). We never asked it
     * to quit: the host owns the renderer's lifetime, so `exit(0)` is as much
     * a surprise as a segfault. The only expected exit is the one disable()
     * causes, and that path is suppressed upstream (the wait is cancelled).
     */
    _onRendererExited(quitIdle = false) {
        const uptimeMs = GLib.get_monotonic_time() / 1000 - this._launchedAtMs;
        this._generation++;
        this._launchGuard.cancel();
        this._cancellable?.cancel();
        this._cancellable = null;
        this._unwatchRendererName();
        this._disarmLaunchDeadline();
        this._privileged = false;
        // Drop all tracked signals for this dead renderer. _spawn()
        // reconnects the map watch for the respawn, so it is dropped here too
        // rather than left dangling on the exited process's would-be windows.
        this._disconnectOverview();
        this._stopHoverWatch();
        this._disconnectWindowSignals();
        this._disconnectSpawnSignals();
        global.display.disconnectObject(this);
        global.backend.get_monitor_manager().disconnectObject(this);
        global.window_manager.disconnectObject(this);
        this._window = null;
        this._monitorIndex = -1;
        this._client = null;
        this._subprocess = null;
        this._announcer?.disable();
        this._announcer = null;
        if (quitIdle) {
            if (!this._refreshHeld) {
                this._log('renderer quit when idle after the refresh landed; starting it again');
                this._spawn();
                return;
            }
            this._log('renderer quit when idle; starting it when there is a pill to show');
            this._waitingForWork = true;
            // It may have decided to quit just as a dictation began.
            this._onDaemonProperties();
            // The daemon may be the last thing in snapd's way: ask now, not at
            // the next poll.
            this._stepAside(true);
            return;
        }
        this._scheduleRestart(/* expected= */ false, uptimeMs);
    }

    /** The renderer is a snap's: ask snapd whether it holds a refresh back. */
    _watchSnapd() {
        if (this._snapdWatch)
            return;
        this._snapdWatch = new SnapdWatch({
            socketPath: GLib.getenv(SOCKET_ENV) || SNAPD_SOCKET,
            seconds: pollSeconds(),
            onChange: held => this._onRefreshHeld(held),
            onAnswer: held => this._stepAside(held),
        });
        this._snapdWatch.start();
    }

    /** snapd started or stopped holding a refresh back for the renderer.
     * Held: it goes at the next moment the pill is hidden, and comes back
     * for each dictation, quitting again when idle, until the refresh has
     * landed. Not held: resident again. */
    _onRefreshHeld(held) {
        this._refreshHeld = held;
        this._log(held
            ? 'snapd holds a refresh for the renderer; it quits when idle'
            : 'no refresh held; the renderer stays up');
        if (held)
            this._quitIfHidden();
        else if (this._waitingForWork && this._proxy.present) {
            this._waitingForWork = false;
            this._spawn();
        }
    }

    /** Stop the daemon once nothing else of the snap runs and snapd holds a
     * refresh back, and start it again when no refresh comes (daemonYield.js). */
    _stepAside(held) {
        const idle = !this._subprocess && this._waitingForWork && this._proxy.present;
        if (held && idle && !this._daemonYield.aside)
            scanOthers(cgroupRoot(), others => this._decideAside(held, others));
        else
            this._decideAside(held, false);
    }

    _decideAside(held, others) {
        const act = this._daemonYield.decide(GLib.get_monotonic_time() / 1000, {
            held,
            childrenGone: !this._subprocess && this._waitingForWork,
            daemonUp: this._proxy.present,
            others,
        });
        if (this._daemonYield.aside && !this._fastPollId) {
            this._fastPollId = GLib.timeout_add_seconds(
                GLib.PRIORITY_DEFAULT, FAST_POLL_SECONDS, () => {
                    this._snapdWatch?.askNow();
                    if (this._daemonYield.aside)
                        return GLib.SOURCE_CONTINUE;
                    this._fastPollId = 0;
                    return GLib.SOURCE_REMOVE;
                });
        }
        if (act === 'stop') {
            const cached = name => this._proxy.proxy?.get_cached_property(name)?.unpack() ?? null;
            if (wantsPill(cached('State'), cached('Activity')))
                this._daemonYield.cancel();
            else
                this._systemctl('stop');
        } else if (act === 'start') {
            this._systemctl('start');
        }
    }

    _systemctl(verb) {
        this._log(`${verb} ${DAEMON_UNIT} for the held refresh`);
        try {
            Gio.Subprocess.new(['systemctl', '--user', verb, DAEMON_UNIT],
                Gio.SubprocessFlags.NONE);
        } catch (e) {
            this._log(`systemctl --user ${verb} ${DAEMON_UNIT} failed: ${e.message}`);
        }
    }

    /** Take a renderer that was not asked to quit idle down, if nothing shows. */
    _quitIfHidden() {
        if (!this._subprocess || this._askedIdleExit || this._privileged)
            return;
        const cached = name => this._proxy.proxy.get_cached_property(name)?.unpack() ?? null;
        if (wantsPill(cached('State'), cached('Activity')))
            return;
        this._log('hiding the renderer for the held refresh');
        this._stopRenderer();
        this._waitingForWork = true;
        this._stepAside(true);
    }

    /** The daemon's state or activity changed: start the renderer that quit
     * idle if there is now something to show. The registration stays, so the
     * daemon does not fall back to a notification across the launch. */
    _onDaemonProperties() {
        if (!this._waitingForWork) {
            if (this._refreshHeld)
                this._quitIfHidden();
            return;
        }
        if (!this._proxy.present)
            return;
        const cached = name => this._proxy.proxy.get_cached_property(name)?.unpack() ?? null;
        if (!wantsPill(cached('State'), cached('Activity')))
            return;
        this._waitingForWork = false;
        this._log('daemon has work; starting the renderer');
        this._spawn();
    }

    _scheduleRestart(expected, uptimeMs) {
        if (this._shutdown.down)
            return;
        const plan = planRestart(this._restartState, {expected, uptimeMs});
        this._restartState = {consecutiveFailures: plan.consecutiveFailures};

        if (plan.enteredSlow) {
            this._log(
                `renderer failed ${plan.consecutiveFailures} times; ` +
                'retrying every 30 s to 5 min while the daemon is up');
        }
        if (!plan.restart)
            return;

        this._cancelPendingRestart();
        this._restartTimeoutId = GLib.timeout_add(
            GLib.PRIORITY_DEFAULT, plan.delayMs, () => {
                this._restartTimeoutId = 0;
                // The daemon can go away inside the backoff window - a crash
                // and a `snap stop` at once. Respawning into that would put
                // the process snapd counts back on the machine with nothing
                // left for it to render.
                if (this._proxy.present)
                    this._spawn();
                return GLib.SOURCE_REMOVE;
            });
    }

    _cancelPendingRestart() {
        if (this._restartTimeoutId) {
            GLib.source_remove(this._restartTimeoutId);
            this._restartTimeoutId = 0;
        }
    }
}
