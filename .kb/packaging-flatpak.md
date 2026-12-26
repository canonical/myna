# Preface

Draft design note: can Myna run as a Flatpak, what must stay outside the sandbox on GNOME, KDE and Xfce, and the shape recommended. Read before building a Flatpak manifest, changing how the daemon finds the input method, or adding a host component. Nothing here is published and no Flathub submission exists.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

The build is not the risk. The risk is what has to live outside the sandbox. Measured on 2026-12-26 on copy-on-write clones of the e2e GNOME (Wayland) and Xubuntu (X11) noble VMs (Flatpak 1.14.6, IBus 1.5.29, GNOME 46): a Flatpak types into a focused field of the host through the platform layer's own IBus injector, with two filesystem grants, no network and no host install (probe: `dev/lab/probes/flatpak-inject.sh`, binary `myna-flatpak-probe`). The same text through the same binary unsandboxed lands identically (control), and with no grant, or with the config grant alone, nothing lands.

Xfce on X11 and Plasma Wayland (Kubuntu resolute, Flatpak 1.16.6, Qt field over text-input-v2) gave the same result. The microphone is proven on all three too (below). Everything else (daemon as session service, shortcut, backends, the HUD itself) is argued from code and portal documentation and marked proven or not.


# Important

- **Injection: proven on GNOME, needs a code fix that is in this branch.** A sandbox has its own pid namespace, so the daemon pid in IBus's address file is never in the sandbox's `/proc`, and `pick_address` rejected every address as stale. Inside a Flatpak (`/.flatpak-info` exists) the socket decides (`inject/ibus/adapters/flatpak.rs`, `address/mod.rs`). Without the patch the same grants fail with "PID 1265 is gone".
- **The two grants.** `--filesystem=xdg-config/ibus:ro` (the address files; `$HOME` stays the real home inside a Flatpak, so the existing `$HOME/.config/ibus/bus` candidate finds them) and `--filesystem=xdg-cache/ibus` (the bus socket, `unix:path=~/.cache/ibus/dbus-XXXX`; a path socket, so `--share=network` is not needed and was shown to change nothing). Read-only on the cache directory was enough too (connect needs no write), so ship `:ro` for both. The daemon registers its engine over that bus (`RegisterComponent` then `CreateEngine`), so no component file is installed on the host. These two grants are real holes: the app can talk to the whole IBus bus, which also sees every IM client's text. Say so in the permission rationale.
- **Microphone: proven on GNOME, Xfce and KDE.** `myna-audio`'s native PipeWire capture records the virtual microphone from inside a Flatpak (47758 samples of the speech clip, RMS 1900 to 2361, native control 2361) with one grant, `--filesystem=xdg-run/pipewire-0`. With no grant, "cannot connect to PipeWire: Creation failed": Flatpak 1.14.6 and 1.16.6 do not expose the socket on their own, and neither knows `--socket=pipewire` (1.16.6: "Unknown socket type"). `--socket=pulseaudio` does not help, Myna has no Pulse capture path. There is no microphone portal: the Camera portal is video only, so the grant is the way until one exists. Recordings: `~/.cache/agent-tmp/myna/lab/flatpak/*/pipewire-socket.wav`.
- **KDE: injection proven, layer-shell survives the sandbox.** On Plasma 6 Wayland the same two grants type into the Qt field. Flatpak 1.16.6 gives the sandbox a security-context Wayland socket, yet KWin still offers it `zwlr_layer_shell_v1` (61 of the session's 62 globals; only `wp_security_context_manager_v1` is hidden), so `myna-hud --host layer-shell` has what it needs. The HUD binary itself was not run in a Flatpak.
- **Not proven:** the GlobalShortcuts portal, background autostart, D-Bus activation, backends as extensions, the HUD binary under Flatpak and fcitx5. Each is argued below with the reason it should or should not work.
- **Do not promise the AMD NPU or NVIDIA.** The NPU is `/dev/accel/accel0`, which Flatpak reaches only through `--device=all` (the permission Flathub reviewers resist). GPU engines need the runtime's GL/CUDA extension. Ship CPU engines first.


# Architecture

## What is the same on every desktop

- **One app, one sandbox.** `com.canonical.Myna` holds the daemon, Settings, HUD, captions and CLI. `myna_core::packaging` and `myna-desktop/src/adapters/flatpak.rs` already name the identity (`/.flatpak-info` application name as the portal app id; `flatpak run --command=myna-hud ID` as the HUD command), so Settings' file grants, the HUD host and the Shell extension already read the daemon's `Packaging` property.
- **Daemon as a session service.** A Flatpak ships no systemd user unit. Use D-Bus activation: export `share/dbus-1/services/com.canonical.Myna.Dictation.service` running `flatpak run --command=myna-desktop com.canonical.Myna`, with `--own-name=com.canonical.Myna.Dictation` (the name is a sub-name of the app id, which Flatpak requires of exported services). Any `gdbus call ... Toggle` (the command every desktop shortcut runs, `TOGGLE_COMMAND`) then starts the daemon. Login autostart goes through the Background portal (`RequestBackground autostart=true`), which works on every desktop with a portal backend that implements it (portal-gtk does, so Xfce too). Not run.
- **Providers.** No socket-activated units. The daemon starts the speech server, `myna-text`, `myna-piper` as child processes (the code path the snap's supervisor and `myna` CLI already take) and publishes `provider.env` under `$XDG_RUNTIME_DIR/app/<id>/myna/providers/`. Backend families (Python venvs, ONNX Runtime) and model weights are too large for one app: make each a Flatpak extension point mounted under `/app/extensions/` (the equivalent of snap components). `myna-models` needs the network and Flatpak grants network per app, not per process, so the offline guarantee (`deny.toml`, daemon and providers offline) cannot hold if the app itself has `--share=network`: models as extensions, fetched by `flatpak install`, never by the app.
- **Microphone.** Proven (Important, above): `--filesystem=xdg-run/pipewire-0`.
- **Global shortcut.** The daemon already speaks `org.freedesktop.portal.GlobalShortcuts` (`shortcut/portal.rs`); portals work unchanged from a sandbox (`ListShortcuts`, `BindShortcuts`). The backend must exist on the host: GNOME 48 and later, Plasma 6, none on Xfce and none on GNOME 46 (noble). Where it does not, the control socket and the host-side `gdbus call ... Toggle` custom shortcut are the fallback; Settings writing that binding (dconf, xfconf, kglobalaccel, `.desktop` files) is a sandbox hole each (`ca.desrt.dconf`, `org.xfce.Xfconf`, `org.kde.kglobalaccel`), so the recommended shape tells the user the one command instead.
- **Settings store.** GSettings keyfile backend under the app's own XDG dirs, as the snap's: nothing on the host reads it.

## GNOME (Wayland)

- Injection: proven, above. IBus is always the framework; no fcitx5.
- Shortcut: portal on GNOME 48+, custom keybinding elsewhere.
- HUD and captions: mutter has no layer-shell, so the host piece is the Shell extension (`extensions/myna-shell`, which reads `Packaging` to run `flatpak run --command=myna-hud`). A Flatpak cannot install an extension: the user installs it from extensions.gnome.org or the distro. It also owns the clipboard (`St.Clipboard`) and the Escape grab (`sessionKeys.js`). Without it: status through notifications only. This is the one mandatory-for-full-function host piece on GNOME.
- Verdict: works with one host extension (optional) and two filesystem grants.

## KDE (Plasma Wayland)

- Injection: proven. IBus through the same two grants works when IBus is Plasma's input method (`kwinrc [Wayland] InputMethod`, which Settings sets today and `ibus start --type kde-wayland`). Doing that from the sandbox needs `--filesystem=xdg-config/kwinrc` and a host `ibus`: leave it to a one-line instruction instead. Proven on Kubuntu resolute with `ibus start --type kde-wayland` run in the session first.
- fcitx5 users: the addon (`client/fcitx5-addon`) is C++ loaded into the host's fcitx5 process, so it must be a host package, and it dials `$XDG_RUNTIME_DIR/myna-fcitx5.sock`, a file directly in the runtime dir. A Flatpak can expose only `--filesystem=xdg-run/NAME`: move the socket into a subdirectory of the runtime dir before a Flatpak can serve it. Until then fcitx5 is not supported from a Flatpak.
- Shortcut: Plasma's portal implements GlobalShortcuts; the portal path should work unchanged.
- HUD and captions: `myna-hud --host layer-shell` is a Wayland client; the layer-shell protocol is the compositor's, so it runs in the sandbox with `--socket=wayland` as far as the globals go (measured). The host supervisor (`myna-hud-host`, an `/etc/xdg/autostart` entry from the deb) is replaced by the daemon spawning the HUD itself. The HUD binary itself was not run.
- Verdict: works with no host piece when IBus is the input method; the fcitx5 route needs a host package and a socket move.

## Xfce (X11)

- Injection: proven. The same probe on the e2e Xubuntu noble clone (Xfce on X11, IBus 1.5.29) typed into the focused field with the same grants: `flatpak-config-cache` landed, and `none` and the config-only grant did not.
- Shortcut: no GlobalShortcuts backend. Fallback is the custom command; Settings cannot write xfconf from the sandbox without `--talk-name=org.xfce.Xfconf`.
- HUD: `--host x11` needs `--socket=x11`; the EWMH window hints and `XGrabKey` Escape grab are plain X clients and work sandboxed.
- Background autostart: portal-gtk. Not run.
- Verdict: works with IBus configured and the toggle command bound by hand.

## Recommended shape

1. One app `com.canonical.Myna`; finish-args `--socket=wayland --socket=fallback-x11 --device=dri --talk-name=...` only as listed here, `--own-name=com.canonical.Myna.Dictation`, `--filesystem=xdg-config/ibus:ro`, `--filesystem=xdg-cache/ibus:ro`. No network, no `--device=all`.
2. Backends and models as extensions; CPU engines first.
3. Host pieces, all optional: the GNOME Shell extension (HUD on GNOME), the fcitx5 addon package, the user's own shortcut binding where no portal backend exists.
4. Land the pid-namespace fix (done here) and move the fcitx5 socket under a directory before any manifest work.
5. Before any promise: `RequestBackground` autostart and D-Bus activation on each desktop, KDE on a Kubuntu clone, and a Flatpak build of the real `myna-desktop` (the probe is one binary on `org.freedesktop.Platform//24.08`, which is end of life: use 25.08 for the real one).
