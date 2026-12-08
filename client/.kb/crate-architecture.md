# Preface

Read when changing Rust workspace dependencies or deciding which crate owns new client behavior.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

Solid arrows are Cargo dependencies. Dashed arrows are runtime integration boundaries.

```mermaid
flowchart TB
    subgraph workspace["client/ Cargo workspace"]
        core["myna-core<br/>contract types, wire codecs, settings"]
        platform["myna-platform<br/>desktop-neutral contracts"]
        freedesktop["myna-freedesktop<br/>shared freedesktop.org backends"]
        audio["myna-audio<br/>PipeWire capture, devices and cues"]
        orchestrator["myna-orchestrator<br/>session and residency FSMs"]
        cli["myna-cli<br/>myna-testbed"]
        desktop["myna-desktop<br/>activation, controller, injection"]
        hud["myna-hud<br/>focus-safe GTK renderer"]
        captions["myna-captions<br/>live-captions GTK window"]
        config["myna-config<br/>Myna Settings + myna-hud-host"]
        text["myna-text<br/>text model provider"]

        audio --> core
        orchestrator --> core
        cli --> core
        cli --> audio
        cli --> orchestrator
        desktop --> core
        desktop --> audio
        desktop --> orchestrator
        desktop --> platform
        freedesktop --> platform
        hud --> freedesktop
        captions --> core
        config --> core
        config --> platform
        config --> freedesktop
        text --> core
    end

    pipewire["PipeWire"] -.->|"capture and device discovery"| audio
    backend["Inference backend<br/>Unix socket"] <-.->|"session events and PCM"| orchestrator
    gsettings[("GSettings")] -.->|"preferences"| core
    shortcut["Custom shortcut<br/>D-Bus / control socket"] -.->|"activation"| desktop
    ibus["IBus"] <-.->|"focus and committed text"| desktop
    desktop -.->|"D-Bus state"| hud
    desktop -.->|"D-Bus Captions"| captions
    shell["GNOME Shell extension"] -.->|"hosts and positions (GNOME)"| hud
    config -.->|"myna-hud-host supervises --host x11 / layer-shell"| hud
    portal["Settings portal"] -.->|"appearance"| freedesktop
    desktop <-.->|"myna-text-v1"| text
```

`myna-core` is the lowest internal layer and must not depend on higher crates. `myna-platform` sits beside it with no internal dependencies and no GTK/D-Bus/gio (`myna-core` links gio, so `myna-platform` does not depend on it). Desktop backends live in the crate of the process that runs them (`.kb/platform-layer.md`), except backends shared by the HUD and Settings, which live in `myna-freedesktop` (gio only, no toolkit, headless-testable). `myna-audio` and `myna-orchestrator` are peers over `myna-core`. `myna-text` is the text-model snaps' daemon and shares only `myna-core` wire types. `myna-hud` and `myna-captions` are separate processes consuming daemon state over D-Bus. `myna-config` ships outside the snap (in `myna-config-deb/`) and also provides `myna-hud-host` for Xfce and Plasma.
