# Preface

Read this file before changing Settings' logic that is not GTK: the domain, the decisions, the presenters, the ports and the runtime adapters.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

`myna-control` is what `myna-config` (GTK) and any later surface (CLI, web) ask to read and operate a machine's Myna. It has no GTK or libadwaita dependency, so `cargo test -p myna-control` runs on a bare host.

Three ports in `ports.rs` and `runtime.rs` separate the logic from how Myna is packaged:

- `PackageRuntime` operates: switch the backend connection, configure a backend, install and remove providers, set the machine up, restart. It declares `RuntimeCapabilities` (`can_install_providers`, `can_switch_connections`, `can_configure_backends`, `can_restart_daemon`, `has_version_skew`) and the `prerequisites` it needs, so a surface offers only what the runtime can do. A method a runtime cannot honour answers `SystemConfiguratorError::unsupported`.
- `BackendRepository` reads backends and what each reports.
- `RuntimeObserver` reads what is installed and which changes run.

Plans carry intent, never commands: `SwitchPlan` names strays and whether to connect, `ApplyPreview` names assignments, a model and an engine. The adapter turns them into commands.

# Important

- Snap knowledge lives only in `src/adapters/snap/`: snapd's REST client, `modelctl`, the `pkexec` executor and its allowlist (`apply_plan.rs`), `MYNA_SNAP_CHANNEL`, `experimental.user-daemons` and `snap.myna.myna.service`. Nothing outside that directory runs `snap` or names a snap's service. Everything that crosses the ports is neutral: `ComponentBuild` (installed pieces), `ProviderStanding` (which providers feed the daemon), `Activity` (what a runtime is doing, `activity.rs`) and a provider id for what snapd calls a snap; the adapter converts (`installed.rs`, `connections.rs`, `changes.rs`). What only a snap needs to know of a failed set-up, the update channel, request names and process lookups are `PackageRuntime`/`RuntimeObserver` methods. The few `snap` words left outside the adapter are msgids (kept stable for translators), fixtures and the composition root in `adapters/mod.rs`.
- The polkit single-prompt and allowlist trust rules in `client/myna-config/AGENTS.md` stay in force: the executor accepts only the shapes `switch_requests` and `modelctl::apply_requests` produce, and `validate_switch_requests` keeps the order and name checks.
- `myna-config/data/com.canonical.Myna.Config.policy` is read by `apply_plan.rs` at build time; the deb stages this crate with `myna-config` (`myna-config-deb/build-source.sh`).
- Fixtures other crates share sit behind the `testing` feature.
- Every user-visible string goes through gettext's `myna-config` domain, listed in `myna-config/po/POTFILES.in`.

# Directory

- `src/adapters/native/` - The snapless runtime: `NativeRuntime`, `repository.rs` (backends and observer from the daemon's `Features` and `ModelEngines` properties and the provider directories), `config.rs` (backend TOML files), `defaults.rs` (a provider's effective settings from its server's `--print-config`), `providers.rs`, `daemon.rs`.
- `src/adapters/snap/` - The snap runtime: `system_configurator/` (`SnapRuntime`), `snapd_client/`, `modelctl.rs`, `connections.rs`, `changes.rs`, `installed.rs`, `install_failure.rs`, `processes.rs`, `usage.rs`, `backend.rs`, `daemon.rs`, `install.rs`, `apply_plan.rs`.
- `src/adapters/client_settings.rs` - GSettings client settings; `src/adapters/mod.rs` composes the runtime, repository and observer.
- `src/runtime.rs` - `PackageRuntime`, `RuntimeCapabilities`, `Prerequisite`, `ComponentBuild`.
- `src/provider_install.rs` - Following an install or any activity to its end through the port.
- `build/`, `data/` - The compile-time snap channel and the add-on catalog.
- `tests/` - Integration suites and `fixtures/`.

# Documents

- `../myna-config/AGENTS.md` - The GTK application and the privilege paths.
- `../.kb/platform-layer.md` - How the desktop is reached.
