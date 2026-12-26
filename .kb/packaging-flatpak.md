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
- **The daemon end to end: proven on GNOME and Xfce (noble clones, Flatpak 1.14.6, runtime 25.08).** `myna-desktop` and the Parakeet int8 provider run in one sandbox; with the virtual microphone playing a speech clip, a `Toggle` on `com.canonical.Myna.Dictation` records, transcribes on the CPU and commits "The quick brown fox jumps over the lazy dog." into the focused field of the host's field app. Grants used: `--filesystem=xdg-config/ibus:ro`, `--filesystem=xdg-cache/ibus`, `--filesystem=xdg-run/pipewire-0`, `--filesystem=xdg-run/myna:create` and no network. The app is 313 MB exported: a managed Python 3.13 under `/app/python`, the Parakeet venv (365 MB) built with `flatpak build --share=network` so every path is the one it runs from; the 775 MB int8 model sits in the app's data directory (`~/.var/app/com.canonical.Myna/data/myna/models`). The daemon owns its bus name with no `--own-name`: `com.canonical.Myna.Dictation` is under the app id.
- **D-Bus activation: proven on GNOME and Xfce.** The exported `com.canonical.Myna.Dictation.service` (`build-finish` rewrites its `Exec` to `flatpak run --command=...`) starts the sandbox when anything calls the name: `StartServiceByName` took the name from unowned to owned and the daemon reported idle. Reading a property starts it too, which is the point: `gdbus call ... Toggle` as a desktop shortcut command needs no running daemon.
- **Background portal: GNOME yes, Xfce no.** On GNOME `RequestBackground autostart=true` from the sandbox wrote `~/.config/autostart/com.canonical.Myna.desktop` (`Exec=flatpak run --command=... com.canonical.Myna`, `X-Flatpak=`), systemd's XDG autostart generator made `app-com.canonical.Myna@autostart.service` from it, and starting that unit (what a login does) brought the daemon up. The permission was preset with `flatpak permission-set background background com.canonical.Myna yes`; without it the portal asks, which was not run. On Xfce the portal frontend has no `org.freedesktop.portal.Background` interface (portal-gtk 1.18 has no backend for it), so the call fails: Xfce users rely on D-Bus activation, or the app writes the autostart entry itself with `--filesystem=xdg-config/autostart`. A real logout and login was not run.
- **fcitx5 socket: moved, proven.** The daemon now listens on `$XDG_RUNTIME_DIR/myna/fcitx5.sock` and the addon dials it (`dev/gated-tests.sh` with a real fcitx5 and the tree's addon: `fcitx5_hw`, 7 passed). In the Flatpak, `--filesystem=xdg-run/myna:create` made exactly that one socket appear in the host's `$XDG_RUNTIME_DIR/myna/`. A host fcitx5 dialing it from outside the sandbox was not run. Keep the providers' own runtime directory private (`MYNA_PROVIDER_DIRS=$XDG_RUNTIME_DIR/app/com.canonical.Myna/providers`), or the share would publish them to the host too.
- **Not proven:** the GlobalShortcuts portal (noble's GNOME 46 has no backend; the daemon logs that the portal owns the shortcut but a press was never made), backends as extensions, the HUD binary under Flatpak, a provider spawned by the daemon (the spike's wrapper script starts it), the Background portal's own permission dialog, a real login autostart, and a real fcitx5 host addon connecting into a sandbox.
- **Do not promise the AMD NPU or NVIDIA.** The NPU is `/dev/accel/accel0`, which Flatpak reaches only through `--device=all` (the permission Flathub reviewers resist). GPU engines need the runtime's GL/CUDA extension. Ship CPU engines first.


# Architecture

## What is the same on every desktop

- **One app, one sandbox.** `com.canonical.Myna` holds the daemon, Settings, HUD, captions and CLI. `myna_core::packaging` and `myna-desktop/src/adapters/flatpak.rs` already name the identity (`/.flatpak-info` application name as the portal app id; `flatpak run --command=myna-hud ID` as the HUD command), so Settings' file grants, the HUD host and the Shell extension already read the daemon's `Packaging` property.
- **Daemon as a session service.** A Flatpak ships no systemd user unit. Use D-Bus activation: export `share/dbus-1/services/com.canonical.Myna.Dictation.service` running `flatpak run --command=myna-desktop com.canonical.Myna`, and no `--own-name` (the name is a sub-name of the app id, which Flatpak allows and requires of exported services). Any `gdbus call ... Toggle` (the command every desktop shortcut runs, `TOGGLE_COMMAND`) then starts the daemon. Login autostart goes through the Background portal (`RequestBackground autostart=true`), which GNOME implements and Xfce does not. Both proven, see Important.
- **Providers.** No socket-activated units. Something in the sandbox must start the speech server, `myna-text` and `myna-piper`; the spike's command is a script that starts the Parakeet server and then `exec`s the daemon, which finds it through `provider.env` in `MYNA_PROVIDER_DIRS`. The production shape (the daemon spawning them, as the snap's supervisor and `myna` CLI do) is not proven. Backend families (Python venvs, ONNX Runtime) and model weights are too large for one app: make each a Flatpak extension point mounted under `/app/extensions/` (the equivalent of snap components). `myna-models` needs the network and Flatpak grants network per app, not per process, so the offline guarantee (`deny.toml`, daemon and providers offline) cannot hold if the app itself has `--share=network`: models as extensions, fetched by `flatpak install`, never by the app.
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
- fcitx5 users: the addon (`client/fcitx5-addon`) is C++ loaded into the host's fcitx5 process, so it must be a host package, and it dials `$XDG_RUNTIME_DIR/myna/fcitx5.sock`, in a directory of its own because a Flatpak can expose only `--filesystem=xdg-run/NAME`. Proven: the socket appears on the host through `--filesystem=xdg-run/myna:create`.
- Shortcut: Plasma's portal implements GlobalShortcuts; the portal path should work unchanged.
- HUD and captions: `myna-hud --host layer-shell` is a Wayland client; the layer-shell protocol is the compositor's, so it runs in the sandbox with `--socket=wayland` as far as the globals go (measured). The host supervisor (`myna-hud-host`, an `/etc/xdg/autostart` entry from the deb) is replaced by the daemon spawning the HUD itself. The HUD binary itself was not run.
- Verdict: works with no host piece when IBus is the input method; the fcitx5 route needs the host addon package (the socket move is done).

## Xfce (X11)

- Injection: proven. The same probe on the e2e Xubuntu noble clone (Xfce on X11, IBus 1.5.29) typed into the focused field with the same grants: `flatpak-config-cache` landed, and `none` and the config-only grant did not.
- Shortcut: no GlobalShortcuts backend. Fallback is the custom command; Settings cannot write xfconf from the sandbox without `--talk-name=org.xfce.Xfconf`.
- HUD: `--host x11` needs `--socket=x11`; the EWMH window hints and `XGrabKey` Escape grab are plain X clients and work sandboxed.
- Background autostart: no portal interface on Xfce (measured); D-Bus activation covers it, see Important.
- Verdict: works with IBus configured and the toggle command bound by hand.

## Recommended shape

1. One app `com.canonical.Myna`; finish-args `--socket=wayland --socket=fallback-x11 --device=dri --talk-name=...` only as listed here, `--filesystem=xdg-config/ibus:ro`, `--filesystem=xdg-cache/ibus`, `--filesystem=xdg-run/pipewire-0`, `--filesystem=xdg-run/myna:create`. No network, no `--device=all`.
2. Backends and models as extensions; CPU engines first.
3. Host pieces, all optional: the GNOME Shell extension (HUD on GNOME), the fcitx5 addon package, the user's own shortcut binding where no portal backend exists.
4. Land the pid-namespace fix and the fcitx5 socket move (both done in this branch).
5. Before any promise: the daemon spawning its providers, extensions for backends and models, the GlobalShortcuts press on a desktop whose portal has a backend, the HUD binary, and a real manifest built from source (the proofs hand-build the app on `org.freedesktop.Platform//25.08` with `flatpak build-finish` and a local repo).
