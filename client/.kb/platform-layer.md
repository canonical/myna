# Preface

Read before adding desktop-specific behavior to any client process, writing a backend for a new desktop, or changing a contract in `myna-platform`.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Myna reaches the desktop through one Starboard-shaped porting layer. `myna-platform` defines desktop-neutral contracts, capability structs, and error types with zero GTK, zbus, gio, or internal dependencies. The toolkit-free Linux backends (text injection, shortcut activation, desktop components) live in `myna-platform-linux`, one cargo feature each, so the daemon, Settings and a command-line tool such as `myna dictate --inject` link only what they use and none pulls in GTK (`myna-core/tests/layering.rs` enforces it); `myna-desktop`, `myna-hud` and `myna-config` are composition roots that pick them. Backends that need a toolkit stay with their process (`GtkAppearance`, the HUD hosts). The shared freedesktop.org backends are in `myna-freedesktop` (gio only, no toolkit; its `testing` feature provides the private-bus stand-in kit). Process cores name contracts, never GNOME, IBus, Mutter, xfconf, or X11.


# Important

- Keep `myna-platform` free of internal and toolkit dependencies; pass plain data, callbacks, or streams.
- Query capabilities, never assume them. Backends report what they can do; callers own policy and user-facing wording/translations.
- Unknown sessions resolve to `Profile::Generic`, never a desktop-specific profile.
- Every backend (mocks included) runs its module's conformance suite. Gaps a fixture cannot observe are asserted explicitly, never skipped.


# Architecture

## Contracts (`myna-platform`)

- `session` - `Session { kind, desktop }` from env snapshot and resolved `Profile`.
- `text_input` - `Injector` -> per-utterance `Target` (commit, preedit, char-before-cursor, focus loss, release), `Injector::activation` handle, `TextInputCapabilities { preedit, surrounding_text, secure_field_detection }`. Backends: fcitx5 (`myna-platform-linux/src/inject/fcitx5/`) while its addon is connected, else IBus (`inject/ibus/`), chosen per press by `inject/framework.rs`; mock. A process other than the daemon (`myna dictate`) takes `inject::for_process()`: IBus only, since fcitx5's addon socket belongs to the daemon. Both share the focus rules (`inject/lease.rs`, `field.rs`) and the target (`target.rs`).
- `activation` - Read/bind/clear toggle and per-setup accelerators (`ToggleSetup <id>`), list/release conflicts, watch changes. `Accelerator` uses spelling-insensitive GTK syntax. `myna-config/src/setup_keys.rs` reconciles stored graph keys with desktop bindings. Backends (`myna-platform-linux/src/activation/`): GNOME media-keys, Xfce xfconf, Plasma kglobalaccel; Qt key codes resolve keysym names through `xkeysym`, not GDK.
- `appearance` - Accent, reduced motion, high contrast readings + watch. Backends: `PortalAppearance` (`myna-freedesktop/src/portal.rs`) layered over each process's GTK fallback.
- `components` - External desktop pieces (GNOME extension, Xfce/Plasma HUD host autostart, Xfce/Plasma IBus setup) with status and non-privileged enable.
- `status_surface` - Pure bottom-centre work-area placement (focus -> pointer -> primary monitor; EWMH struts on X11). Backends: GNOME extension `place.js`, HUD X11 and layer-shell hosts.
- `speech` - `Speaker` queues TTS in a language, by the chosen voice when it reads that language. Backend: voice snaps over `myna-voice-v1`, played on PipeWire (`myna-providers/src/voice.rs`); desktop-neutral, never speech-dispatcher.
- `clipboard` - `Clipboard` sets CLIPBOARD selection (2 s timeout each way). Confined daemon uses a D-Bus handshake (`myna-desktop/src/dbus/clipboard.rs`: `ClipboardRequest` property -> `TakeClipboard(id)` once -> `ClipboardOwned(id, ok)`; properties cross confinement where signals do not). Owners (`clipboard::host`): GNOME extension (`St.Clipboard`), HUD on X11 non-GNOME (`myna-hud/src/clipboard.rs`), none on Plasma/Generic.
- `session_keys` - `SessionKeys::grab(Key::Escape, on_press)` grabs Escape only while processing (one report per physical press, no repeats) and forwards to daemon `Escape()`. Backends: GNOME extension (`sessionKeys.js`, `Shell.ActionMode.NORMAL`), HUD on X11 non-GNOME (`XGrabKey` with Caps/Num Lock variants), `NoSessionKeys` on Wayland layer-shell.
- `Subscription` - Watch handle; drop stops watching.

## Status surface hosts and supervisor

- **X11 host (`myna-hud --host x11`, `myna-hud/src/host/x11.rs`)** - Exits 78 on Wayland; pins GDK to X11. Uses direct `x11rb` on the XID: `_NET_WM_WINDOW_TYPE_NOTIFICATION` (unfocused, above fullscreen, no xfwm4 dock shadow), `_NET_WM_USER_TIME=0`, no `WM_TAKE_FOCUS`, `PPosition` set before map and re-applied on `MapNotify` (GDK strips it on layout), post-map `WM_HINTS` input=false + `_NET_WM_STATE_STICKY`, empty input shape re-applied on `MapNotify` (xfwm4 copies shape on ShapeNotify), work area from `_NET_CLIENT_LIST` struts plus unstrutted bottom DOCKs. Tested via `tests/x11_host_e2e.rs` under Xvfb.
- **Layer-shell host (`myna-hud --host layer-shell`, `myna-hud/src/host/layer_shell.rs`)** - Exits 78 on non-Wayland or if `gtk_layer_is_supported` is false. Overlay layer, bottom-anchored with `BOTTOM_MARGIN`, exclusive zone 0, keyboard interactivity none, empty input region, namespace `myna-hud`. `gtk4-layer-shell` must load before `libwayland-client` (direct binary dep ensures breadth-first loader order; snap builds 1.3.0 against GNOME SDK). Tested under headless sway (`tests/layer_shell_host_e2e.rs`).
- **Captions window hosts (`myna-captions --host x11|layer-shell`, `myna-captions/src/host.rs`)** - Off GNOME the captions window hosts itself the same way: an overlay-layer surface anchored top left (margins are its place, keyboard none except while a speaker is renamed, namespace `myna-captions`) or an X11 window with `_NET_WM_STATE_ABOVE`/`STICKY`, `_NET_WM_USER_TIME=0`, input refused in `WM_HINTS` and no `WM_TAKE_FOCUS`. Neither compositor moves it, so a drag on the title moves it and one on the corner resizes it; the place is kept in `$XDG_CONFIG_HOME/myna/captions-window`. KWin leaves no window focused after a rename.
- **HUD host supervisor (`myna-hud-host`, `myna-config/src/hud_host/`)** - Runs the HUD and the captions window, one `Machine` each, each the binary the daemon's `Packaging` property names (`snap run myna.hud`/`myna.captions` for a snap daemon, `myna-hud`/`myna-captions` beside the host or on `PATH` for a native one; `$MYNA_HUD_BINARY` and `$MYNA_CAPTIONS_BINARY` over both; a daemon with no property reads as the released snap); the captions window is never registered with the daemon. Shipped in `myna-config` deb at `/usr/libexec/myna-config`, launched via `/etc/xdg/autostart/com.canonical.Myna.HudHost.desktop` (`OnlyShowIn=XFCE;KDE;`; Xfce lacks `graphical-session.target`). Picks `layer-shell` on Wayland else `x11`, watches `com.canonical.Myna.Dictation`, calls `RegisterClient` synchronously before spawning the HUD with `--host <kind>` (avoiding fallback toasts during 4 s snap startup), SIGTERM/SIGKILL(3 s) when daemon exits (preventing snap refresh blocks, #38), backs off 0.5-30 s (dormant after >5 rapid failures), stops on exit 78, and exits when the display socket closes (logout). Policy in `hud_host/machine.rs` mirrors `extensions/myna-shell/respawn.js`.

## Settings, appearance, and profile selection

- **Desktop backends (`myna-platform-linux/src/activation/` and `components/`)**, composed by Settings in `myna-config/src/platform/mod.rs`:
  - *GNOME*: `GnomeActivation` (media-keys, `-static` reserved) + `GnomeComponents` (shell extension). `myna-desktop --install-shortcut` stays GNOME-only via `dconf` (snap cannot see host schemas).
  - *Xfce*: `XfconfActivation` (requires `/commands/custom/override=true`; conflicts with `/commands/custom` and `/xfwm4/custom`). `HostComponents` checks IBus (`im-config -n ibus`, needs relogin) and HUD host autostart (starts `NeedsRelogin` immediately via `systemd-run --user --unit=myna-hud-host`, #79). Missing/incompatible IBus holds the onboarding wizard and flags Diagnostics.
  - *KDE*: `KglobalaccelActivation` (2 s bus timeout; command shortcuts as `~/.local/share/applications/com.canonical.Myna.Toggle-<FNV-1a>.desktop` with `X-KDE-GlobalAccel-CommandShortcut=true`). Accounts for kglobalacceld 6.6.5 quirks: command-hashed filename (components cache `Exec` until logout), placeholder register/unregister to grab `_launch`, 3 s KSycoca retry, read-back check on `setForeignShortcutKeys`, 4-int key sequences (fewer aborts KWin), Qt key codes. `HostComponents` checks kwinrc `[Wayland] InputMethod` and runs `ibus start --type kde-wayland` (only when unset; running it when already set hangs in IBus 1.5.34).
- **Appearance (`PortalAppearance` over GTK fallback)** - Reads `org.freedesktop.portal.Settings` `org.freedesktop.appearance` (`ReadAll` 2 s timeout + `SettingChanged`); unset/out-of-gamut keys fall back to GTK. On GNOME, HUD prefers theme `@accent_bg_color` first to keep Yaru tinting; on Plasma, portal accent is used directly. HUD's three symbolic icons are compiled as a GResource into hicolor fallback so Breeze (absent from gnome-extension snap runtimes) never draws `image-missing`.
- **Profile selection** - Resolved once per composition root via `Profile::select(&SessionEnv::from_process())`: first known entry in `XDG_CURRENT_DESKTOP`; session kind from live `WAYLAND_DISPLAY`, else `DISPLAY`, else `XDG_SESSION_TYPE`. GNOME -> `Gnome`, Xfce on X11 -> `Xfce` (Wayland -> `Generic`), KDE on Wayland -> `Kde` (X11 -> `Generic`), else `Generic`. `MYNA_PLATFORM=gnome|xfce|kde|generic` overrides for tests (invalid value errors).
- **Daemon startup caveat** - The snap user service starts before the session exports `DISPLAY`/`XDG_SESSION_TYPE`/`XDG_CURRENT_DESKTOP`, and AppArmor denies reading `systemd1.Manager.Environment`, so the daemon never resolves session profile from its startup environment.

## Conformance

`myna-platform`'s `conformance` feature carries Starboard-style suites (text input, activation, appearance, speech, clipboard, session keys) proven against flawed reference backends (`myna-platform/tests/`). Every concrete backend runs its suite: e.g. `IbusInjector` (`the_ibus_backend_conforms` in `myna-desktop/tests/ibus_hw.rs`, which also drives the controller, `MYNA_IBUS_TESTS`), `Fcitx5Injector` (`the_fcitx5_backend_conforms` in `fcitx5_hw.rs`, `MYNA_FCITX5_TESTS`, a headless fcitx5 with the tree's addon), GNOME/Xfce/KDE activation on private buses (`myna-platform-linux/tests/`, stand-in xfconfd and kglobalaccel in `myna-freedesktop`'s `testing` kit), `PortalAppearance` + GTK appearance under `dev/headless-gtk.sh` (Xvfb and headless mutter), X11 clipboard and session keys under Xvfb. Caller-owned invariants (discard on focus loss, no preedit when unsupported, `dictates_into`) are pinned in controller tests.
