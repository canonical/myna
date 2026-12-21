//! Toolkit-free control library behind Myna Settings and the `myna` CLI.

/// The `GLib` log domain: `G_MESSAGES_DEBUG=myna-config` shows its debug lines.
pub const LOG_DOMAIN: &str = "myna-config";

pub use myna_platform_linux::command;

pub mod active_backend;
pub mod adapters;
pub mod addons;
pub mod backend_apply;
pub mod backend_controller;
pub mod daemon_packaging;
pub mod diagnostics;
pub mod domain;
pub mod downloads;
pub mod engine_row;
pub mod failure;
pub mod file_grant;
pub mod graph_edit;
pub mod graphs_view;
pub mod install_failure;
pub mod install_progress;
pub mod machine;
pub mod markup;
pub mod model_family;
pub mod myna_settings;
pub mod onboarding;
pub mod operation_gate;
pub mod performance;
pub mod plugins;
pub mod ports;
pub mod presentation;
pub mod provider_install;
pub mod runtime;
pub mod secret_store;
pub mod setup_keys;
pub mod setup_start;
pub mod shortcut;
pub mod snap_changes;
pub mod sound_preview;
pub mod sources;
pub mod step_options;
pub mod step_view;
pub mod text_install;
pub mod text_models;
pub mod transcribe;
pub mod voices;
