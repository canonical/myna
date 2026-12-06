// extension.js — GNOME Shell entry point for the Myna dictation indicator
// (feature 004-gnome-shell-indicator, 2026-08-26 architecture revision;
// contract extension.md XH1–XH12).
//
// The extension is now a thin OVERLAY HOST, not a renderer. It no longer
// draws the HUD or consumes com.canonical.Myna.Dictation itself — the standalone
// myna-hud application does both. This file launches and hosts that
// application's window as a focus-safe overlay (host.js — spawn, adopt,
// dock-type, position, supervise).
//
// The one thing it draws itself is the draft of a dictation whose text is
// held back from the field (draft.js), as a bubble above the pill it hosts.
// It does NOT touch the dictation state: the renderer reads it
// directly. Fallback suppression uses `com.canonical.Myna.Dictation`
// `RegisterClient`/`NameOwnerChanged` pruning instead. disable() tears the
// host down with no leaks (XH7); re-enable re-establishes cleanly.

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {ClipboardOwner} from './clipboard.js';
import {DictationProxy} from './dictationProxy.js';
import {watchDashToDockStruts} from './dockStrutsConsumer.js';
import {LiveRegion} from './announcer.js';
import {CaptionsOverlay} from './captionsOverlay.js';
import {DictationDraft} from './draft.js';
import {OverlayHost} from './host.js';
import {EscapeFollower, GnomeSessionKeys} from './sessionKeys.js';
import {chooseMonitorIndex} from './place.js';

export default class MynaShellExtension extends Extension {
    enable() {
        // One proxy for the daemon, shared by the host (renderer lifetime
        // from `g-name-owner`), the announcer (State/StatusMessage) and the
        // clipboard. A single name watch; avoid a second bus_watch_name.
        this._proxy = new DictationProxy({log: msg =>
            console.log(`[myna-shell] ${msg}`)});
        this._proxy.start();

        // The daemon's Clipboard output: this sets the selection from inside
        // the compositor, on Wayland and X11 alike, focus-independent.
        this._clipboard = new ClipboardOwner({
            proxy: this._proxy,
            // shexli-ci: EGO-A-005 - the daemon's Clipboard output is the feature: write-only, no read of the selection
            setText: text => St.Clipboard.get_default()
                .set_text(St.ClipboardType.CLIPBOARD, text),
            log: msg => console.log(`[myna-shell] ${msg}`),
        });
        this._clipboard.enable();

        // Escape, held for the daemon from the microphone closing until the
        // dictation is delivered: one press skips the running step, two
        // cancel the dictation. Only for that span, so the focused
        // application has Escape at every other time.
        this._proxy.whenReady(() => {
            if (!this._proxy)
                return;
            this._escape = new EscapeFollower({
                proxy: this._proxy,
                keys: new GnomeSessionKeys({
                    display: global.display,
                    wm: Main.wm,
                    bindingName: Meta.external_binding_name_for_action,
                    flags: Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
                    modes: Shell.ActionMode.NORMAL,
                }),
                report: () => this._proxy.proxy?.call('Escape', null,
                    Gio.DBusCallFlags.NO_AUTO_START, -1, null, null),
                log: msg => console.log(`[myna-shell] ${msg}`),
            });
            this._escape.enable();
        });

        // The monitor the user is working on: the focused window's, NOT
        // the primary one. Dictated text lands in the focused window, so
        // the pill has to be on the same screen the user is typing into;
        // on a laptop-plus-external setup the primary monitor is usually
        // the one they are not looking at.
        const resolveTargetMonitor = () => chooseMonitorIndex({
            focusMonitor: global.display.focus_window?.get_monitor() ?? -1,
            pointerMonitor: global.display.get_current_monitor?.() ?? -1,
            primaryIndex: Main.layoutManager.primaryIndex,
            monitorCount: Main.layoutManager.monitors.length,
        });
        // That monitor's work area, so the pill sits beside the
        // panel/dock rather than under them (place.js owns the maths).
        const getWorkAreaForMonitor = index => {
            if (index < 0)
                return null;
            // getWorkAreaForMonitor returns a Meta.Rectangle BOXED
            // struct: its fields are GObject properties, so object
            // spread ({...workArea}) copies nothing from it. Normalize to
            // a plain object here so the host's placement math (which
            // spreads the work area) sees real values.
            const rect = Main.layoutManager.getWorkAreaForMonitor(index);
            return {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            };
        };

        // The live captions, drawn by the shell itself on every session
        // kind: a window cannot stay above a fullscreen one on Wayland.
        this._region = new LiveRegion();
        this._captions = new CaptionsOverlay({
            proxy: this._proxy,
            targetMonitor: resolveTargetMonitor,
            getPillRect: () => this._host?.pillRect ?? null,
            getDraftRect: () => this._draft?.rect ?? null,
            announce: text => this._region?.announce(text),
        });
        this._captions.enable();

        // The overlay host adopts the renderer window through
        // Meta.WaylandClient, which only exists under Wayland. On X11 (mutter
        // that still supports it) we leave `this._host` unset and do nothing
        // more - the daemon falls back to desktop notifications - rather than
        // retry a Wayland-only API. Mutter 17+/Shell 49+ dropped X11, so an
        // absent probe means Wayland.
        const isWayland = Meta.is_wayland_compositor?.() ?? true;
        if (!isWayland)
            return;

        this._draft = new DictationDraft({
            proxy: this._proxy,
            getWorkArea: () => getWorkAreaForMonitor(resolveTargetMonitor()),
            getPillRect: () => this._host?.pillRect ?? null,
            onMoved: () => this._captions?.relayout(),
        });
        this._draft.enable();

        this._host = new OverlayHost({
            proxy: this._proxy,
            resolveTargetMonitor,
            getWorkAreaForMonitor,
            // An overlay dock (dash-to-dock auto-hide) claims no strut, so it
            // does not shrink the work area; its reserved extent lets the
            // host raise the pill above where the dock would slide out. Keyed
            // by monitor: the dock and the pill need not share one.
            getDockReservedExtent: index =>
                this._dockMonitors?.[index] ?? null,
        });

        // Wait for startup-complete, as DIN and dash-to-dock do.
        if (Main.layoutManager._startingUp) {
            Main.layoutManager.connectObject('startup-complete',
                () => this._host.enable(), this);
        } else {
            this._host.enable();
        }

        // Follow Main.layoutManager.dashToDockStruts so the pill is never placed
        // auto-hide dock would cover it. `this` is the connectObject owner,
        // so the handler is auto-disconnected when the struts object is
        // destroyed (dash-to-dock disabled).
        this._dockWatch = watchDashToDockStruts(this, monitors => {
            this._dockMonitors = monitors;
            this._host.positionNow();
        });
    }

    disable() {
        this._captions?.disable();
        this._captions = null;
        this._region?.destroy();
        this._region = null;
        this._escape?.disable();
        this._escape = null;
        this._clipboard?.disable();
        this._clipboard = null;
        if (this._host) {
            Main.layoutManager.disconnectObject(this);
            this._dockWatch?.disconnect();
            this._dockWatch = null;
            this._dockMonitors = null;
            this._host.disable();
            this._host = null;
            this._draft?.disable();
            this._draft = null;
        }
        this._proxy?.stop();
        this._proxy = null;
    }
}
