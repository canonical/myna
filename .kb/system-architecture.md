# Preface

Visual overview of Myna's runtime components and trust boundaries. Use subsystem diagrams for implementation-level structure.

Read the top-level `.kb/agents.md` file before continuing below.


# Important

- Myna is strictly offline: no component needs the network for core function or falls back to remote services. `client/deny.toml` bans network client crates from the client.
- Captured audio lives only in bounded in-memory buffers and is never persisted by default. Transcript text goes only to the target field, connected text providers of an active graph, and D-Bus `DraftText`/`DraftTail` while held (`client/.kb/processing-graphs.md`); other D-Bus status, HUD, and logs carry state and energy only.

- Packagings wrap a packaging-agnostic core: it runs identically from `make install` with no snapd. Snap knowledge (`SNAP*`, `/snap/`, `/var/snap`, `snapd.socket`, `modelctl`, `snap run`) stays in `*-snap/` and `adapters/snap/` modules, and `dev/checks/boundary.py` (`make check`) fails when code outside them names it (`.kb/packaging-agnostic-core.md`). The daemon says how it is packaged on D-Bus (`Packaging`) and Settings reaches packaging operations through the `PackageRuntime` port, so surfaces never probe the machine.


# Architecture

The snap topology, which is what ships. A native install has the same processes and sockets without snapd; its differences follow the diagram.

```mermaid
flowchart LR
    user([User])
    app["Focused application"]
    snapd["snapd"]

    subgraph desktop["Ubuntu desktop session"]
        pipewire["PipeWire"]
        client["Myna client snap<br/>myna-desktop"]
        settings[("GSettings<br/>keyfile store")]
        ibus["IBus"]
        shell["GNOME Shell extension"]
        hud["myna-hud"]
        hudhost["myna-hud-host<br/>Xfce/Plasma supervisor (myna-config deb)"]
    end

    subgraph inference["Inference backend snap"]
        socket["inference-provider<br/>content interface"]
        server["myna-server"]
        engine["Selected inference engine"]
        artifacts[("Model and runtime<br/>components")]
        modelctl["modelctl"]
    end

    user -->|"speaks"| pipewire
    user -->|"activates dictation"| client
    pipewire -->|"PCM audio"| client
    settings -->|"preferences"| client

    client -->|"WebSocket over Unix socket<br/>PCM frames"| socket
    socket --> server
    server --> engine
    artifacts --> engine
    server -->|"transcript events"| socket
    socket --> client

    client -->|"committed text"| ibus
    ibus --> app
    client -.->|"D-Bus state"| shell
    shell -->|"hosts (GNOME)"| hud
    hudhost -->|"supervises --host x11 / layer-shell"| hud
    hudhost -.->|"watches the daemon's bus name"| client

    snapd -->|"installs and connects"| client
    snapd -->|"installs components"| artifacts
    modelctl -->|"selects model and engine"| engine
```

The HUD has two hosts: on GNOME the Shell extension starts and positions it; on Xfce and Plasma `myna-hud-host` (in `myna-config` deb, XDG autostart) supervises `myna-hud --host x11` (or `--host layer-shell` on Wayland) only while the daemon owns its D-Bus name, and the HUD places itself.

Only the client has microphone and desktop access. Inference backends receive PCM over a local Unix socket with no network or microphone access. Backends share their socket through an `inference-provider` content slot containing `provider.env` (`PROVIDER_ID`, `ROLE`, `UNIX_SOCKET`; a released snap's `SNAP_NAME` reads as the id); the client scans connected shares at each activation and uses the live speech socket, refusing ambiguity when multiple exist. Text-model providers (`myna-text`, `myna-translation`) share the same plug with `ROLE=text` in `provider.env`, skipped by speech lookup and queried by the processing graph. Unstable text stays presentation state; only committed text reaches IBus.

On a native install (`make install`, `.kb/install.md`) systemd user units replace snapd's services. Each provider is socket-activated and publishes the same `provider.env` under `$XDG_RUNTIME_DIR/myna/providers/<id>/` instead of a content slot, so the first connection starts it. `myna-models` fetches sha256-pinned weights in place of snap components, and is the only part that uses the network; server profiles and `--device auto` replace `modelctl`. The `myna` CLI runs capture, providers and processing graphs in its own process, and uses D-Bus only for `status` and `toggle`.
