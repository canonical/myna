//! Processing graphs, topology, step solver, text-provider wire, and
//! declarative step options for Myna.
//!
//! Pure domain crate (zero GLib/GIO or GUI toolkit dependencies) shared by
//! `myna-settings`, `myna-audio`, `myna-text`, `myna-desktop`, and
//! `myna-config`.

pub mod command_output;
pub mod engines;
pub mod features;
pub mod graph_store;
pub mod graphs;
pub mod step_options;
pub mod table_diff;
pub mod text;
pub mod text_wire;
pub mod topology;
