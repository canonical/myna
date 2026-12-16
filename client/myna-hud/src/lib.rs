//! `myna-hud` — the dictation indicator renderer application (feature 004,
//! 2026-08-26 architecture revision; research R21–R27).
//!
//! The HUD pill and its GPU wave ribbon are drawn by this standalone GTK4 +
//! libadwaita application. On GNOME the `myna-shell` extension hosts its
//! window as a focus-safe overlay (dock-typed, window-list-hidden,
//! click-through — it launches and positions us; we never position or
//! type ourselves). Elsewhere the same binary is the development lab
//! (`--lab`) and the backend simulator (`--serve-dbus`).
//!
//! Module layout (plan.md Project Structure):
//! - **Pure, std-only, unit-tested** (the source of truth for every
//!   contract guarantee is encoded as Rust unit tests in
//!   `client/myna-hud/tests/`):
//!   [`states`] (wire state → descriptor),
//!   [`vumeter`] (calibrated envelope),
//!   [`ribbon`] (strand model + phase machine),
//!   [`shader`] (GLSL generator + uniform packing — GPU-only per R23,
//!   the Cairo painter is deliberately not ported),
//!   [`hud_logic`] (icon/phase/color/notice rules),
//!   [`accent`] (accent-color resolution rules, R26),
//!   [`simulator`] (lab-controls ↔ wire-state mapping),
//!   [`draft`] (what the draft bubble says).
//! - **Application half** (Phase C): the window/pill UI, `GLArea` renderer,
//!   D-Bus consumer, lab and simulator modes.
//!
//! Privacy invariant: state and level, plus the text a processing graph
//! holds back (`DraftText`/`DraftTail`), which [`bubble`] renders where the
//! HUD hosts itself. Nothing here logs or persists that text; no network.

pub mod accent;
pub mod appearance;
pub mod bar;
pub mod bubble;
pub mod bus;
pub mod clipboard;
pub mod dbus_consumer;
pub mod draft;
pub mod gl;
pub mod host;
pub mod hud_logic;
pub mod indicator;
#[cfg(dev_lab)]
pub mod lab;
pub mod notice_slot;
pub mod pill;
pub mod platform;
pub mod ribbon;
pub mod segmented_meter;
#[cfg(dev_lab)]
pub mod serve;
#[cfg(dev_lab)]
pub mod session_control;
pub mod session_keys;
pub mod shader;
pub mod signals;
pub mod simulator;
pub mod states;
pub mod vumeter;
pub mod window;
