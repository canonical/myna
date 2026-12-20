# Preface

Read before adding or moving a Linux desktop backend, or when a command-line tool needs one.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

The concrete Linux backends of the `myna-platform` contracts, linking no GUI toolkit, so the daemon, Myna Settings and command-line tools (`myna dictate --inject`) share one implementation. `.kb/platform-layer.md` has the contracts and the conformance rule; `.kb/desktop-integration.md` has the IBus invariants the injector keeps.

# Important

- Each family is a cargo feature; a process enables only what it uses. `myna-core/tests/layering.rs` fails on any GTK, libadwaita or x11rb import here.
- Never add a signal stream or property-caching proxy to the IBus injector's zbus connection (ibus-daemon before 1.5.31 panics zbus).
- A process other than the daemon injects through `inject::for_process()`; fcitx5's addon socket is the daemon's.
- Snap knowledge stays in `adapters/snap` modules.
- Backends that need a toolkit (`GtkAppearance`, the HUD hosts) stay with their process.

# Directory

- `src/inject/` - `inject` feature: `IbusInjector`, `Fcitx5Injector`, the per-press `FrameworkInjector`, lazy reconnect, focus and lease rules, and the field-modelling `MockInjector` (`test-support`).
- `src/bind.rs` - `inject` feature: control and addon socket binding with backoff.
- `src/activation/` - `activation` feature: GNOME media-keys, Xfce xfconf, Plasma kglobalaccel, and the recogniser of Myna's own shortcut commands.
- `src/components/` - `components` feature: the GNOME extension, Xfce and Plasma IBus setup and HUD host autostart.
- `src/command.rs` - `components` feature: the bounded command runner they spawn through.
- `tests/` - The backends' conformance and behaviour suites on private buses; the gated IBus hardware suite is `myna-desktop/tests/ibus_hw.rs`.
