# Preface

Read when changing Rust workspace dependencies or deciding which crate owns new client behavior.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

Solid arrows are Cargo dependencies. Dashed arrows are runtime integration boundaries.

```mermaid
flowchart TB
    subgraph workspace["client/ Cargo workspace"]
        core["myna-core<br/>pure wire, audio, diff, locale"]
        clock["myna-clock<br/>the one source of timers"]
        graphs["myna-graphs<br/>processing graphs, topology, solver, text_wire, step_options"]
        settings["myna-settings<br/>GSettings/GIO store, history, session locale"]
        platform["myna-platform<br/>desktop-neutral contracts"]
        platformlinux["myna-platform-linux<br/>toolkit-free injection, shortcut and component backends"]
        freedesktop["myna-freedesktop<br/>shared freedesktop.org backends"]
        audio["myna-audio<br/>PipeWire capture, devices and cues"]
        orchestrator["myna-orchestrator<br/>session and residency FSMs"]
        providers["myna-providers<br/>provider clients, graph run, delivery, session loop"]
        cli["myna-cli<br/>myna"]
        desktop["myna-desktop<br/>activation, controller, injection"]
        hud["myna-hud<br/>focus-safe GTK renderer"]
        captions["myna-captions<br/>live-captions GTK window"]
        control["myna-control<br/>Settings control plane, no GTK"]
        config["myna-config<br/>Myna Settings + myna-hud-host"]
        text["myna-text<br/>text model provider"]
        piper["myna-piper<br/>voice model provider"]
        diarization["myna-diarization<br/>speaker provider"]

        graphs --> core
        clock --> core
        settings --> core
        settings --> graphs
        audio --> core
        audio --> graphs
        audio --> clock
        orchestrator --> core
        orchestrator --> clock
        providers --> core
        providers --> clock
        providers --> graphs
        providers --> settings
        providers --> platform
        providers --> audio
        providers --> orchestrator
        providers --> platformlinux
        cli --> core
        cli --> audio
        cli --> orchestrator
        cli --> providers
        cli --> platformlinux
        cli --> clock
        cli --> graphs
        cli --> platform
        cli --> settings
        desktop --> core
        desktop --> graphs
        desktop --> settings
        desktop --> audio
        desktop --> orchestrator
        desktop --> providers
        desktop --> platform
        desktop --> platformlinux
        desktop --> clock
        platformlinux --> platform
        platformlinux --> freedesktop
        platformlinux --> core
        platformlinux --> clock
        platformlinux --> settings
        freedesktop --> platform
        hud --> freedesktop
        hud --> core
        hud --> platform
        captions --> core
        captions --> settings
        config --> control
        control --> core
        control --> graphs
        control --> settings
        control --> audio
        control --> platform
        control --> platformlinux
        control --> freedesktop
        config --> core
        config --> graphs
        config --> settings
        config --> audio
        config --> platform
        config --> freedesktop
        config --> platformlinux
        text --> core
        text --> graphs
        piper --> core
        diarization --> core
        diarization --> clock
    end

    pipewire["PipeWire"] -.->|"capture and device discovery"| audio
    backend["Inference backend<br/>Unix socket"] <-.->|"session events and PCM"| orchestrator
    gsettings[("GSettings")] -.->|"preferences"| settings
    shortcut["Custom shortcut<br/>D-Bus / control socket"] -.->|"activation"| desktop
    ibus["IBus"] <-.->|"focus and committed text"| desktop
    desktop -.->|"D-Bus state"| hud
    desktop -.->|"D-Bus Captions"| captions
    shell["GNOME Shell extension"] -.->|"hosts and positions (GNOME)"| hud
    config -.->|"myna-hud-host supervises --host x11 / layer-shell"| hud
    portal["Settings portal"] -.->|"appearance"| freedesktop
    desktop <-.->|"myna-text-v1"| text
    desktop <-.->|"myna-voice-v1"| piper
    desktop <-.->|"myna-diarization-v1"| diarization
```

`myna-core` is the lowest internal layer (pure protocol, audio, text-diff, retraction, socket, locale/language, and wire types; zero GLib/GIO, GTK, or regex dependencies) and must not depend on higher crates. `myna-graphs` sits directly above `myna-core` (processing graphs, topology, step solver, `text_wire`, and declarative `step_options`; zero GLib/GIO or GTK). `myna-settings` owns the GSettings/GIO persistence and session-locale adapters on top of `myna-core` and `myna-graphs`, keeping GLib/GIO out of pure wire, audio, CLI, and provider crates. `myna-platform` sits beside `myna-core` with no internal dependencies and no GTK/D-Bus/gio. The toolkit-free Linux backends live in `myna-platform-linux`, a feature per family (`inject`, `activation`, `components`), for the daemon, Settings and command-line tools alike (`.kb/platform-layer.md`); backends shared by the HUD and Settings stay in `myna-freedesktop` (gio only, no toolkit, headless-testable), which `myna-platform-linux` builds on. `myna-clock` is the one place a timer is taken from tokio (`dev/checks/clock_timers.py` fails the build on a `tokio::time` sleep, timeout or interval anywhere else outside tests); it depends on `myna-core` alone and `myna-orchestrator` re-exports it as `clock`. `myna-audio` and `myna-orchestrator` are peers over `myna-core` (`myna-audio` also reads `myna-graphs` source descriptors). `myna-text` is the text-model snaps' daemon and depends only on `myna-core` and `myna-graphs` (zero GLib/GIO). `myna-piper` is the voice-model snap's daemon and depends only on `myna-core`; `myna-diarization` is the speaker provider's, on `myna-core` and `myna-clock`. `myna-providers` is where every process that runs a graph or talks to a provider gets its clients: the text catalog and `process` (a graph's steps on a piece of text, headless), the voice and diarization clients, the engine scan, output delivery and the held-text rules. It reads provider directories through `myna-orchestrator`'s `backend::share`, history record types through `myna-settings`, and knows no packaging (a caller passes `ProviderTrust` and the `Packaging` it runs in). It also owns the dictation session loop: `DesktopController` (trigger, injector, indicator and session factory, with the streaming hold loop), the `Pipeline` that runs the graph on each piece of text and records the dictation (file jobs, activity tracker, tape), and the `Indicator` boundary. The daemon and the `myna` CLI are its consumers, so `myna dictate` runs the daemon's own controller and hold loop with a one-shot trigger and no daemon crate; `myna-desktop` keeps what is bound to its bus (indicator implementations, the activity publisher, the held-text view) and re-exports the rest. The daemon's `Tracker` is a `Progress`, a command line passes none. `myna-core/tests/layering.rs` keeps `myna-cli` and `myna-providers` from depending on `myna-desktop`, `myna-config`, `myna-hud` or `myna-captions`. `myna-hud` and `myna-captions` are separate processes consuming daemon state over D-Bus. `myna-control` is Settings' toolkit-free control plane above them (domain, presenters, the `PackageRuntime`, `BackendRepository` and `RuntimeObserver` ports and the snap adapter that holds every snapd, modelctl and pkexec detail); it has no GTK or libadwaita, so a CLI or web surface can reuse it, and `myna-config` is its GTK shell. `myna-config` ships outside the snap (in `myna-config-deb/`) and also provides `myna-hud-host` for Xfce and Plasma.

Packaging knowledge has one place per crate, an `adapters/snap` module (`myna-control`, `myna-desktop`, `myna-orchestrator`, `myna-platform-linux`, `myna-text`, `myna-piper`, `myna-diarization`), and the crate's neutral code reaches it through a port or a `Packaging` value: `myna-control`'s `PackageRuntime` (`SnapRuntime`, `NativeRuntime`, chosen by `adapters::selected()`: `--runtime`, else `MYNA_RUNTIME`, else the daemon's advertised `Packaging`), `myna-desktop`'s `adapters::current()` and `trust()` (a `myna-core` `ProviderTrust`), `myna-orchestrator`'s `BackendSocket`. `myna-core` and `myna-settings` know no snap at all. `dev/checks/boundary.py` fails `make check` when a string literal outside those modules (and the `*-snap/` directories) holds `SNAP_*`, `/snap/`, `/var/snap`, `snapd.socket`, `modelctl` or `snap run`; `dev/checks/boundary-allowlist.txt` lists the files still to move, each with its task, plus fixtures of what the last release wrote (`released-compat`).
