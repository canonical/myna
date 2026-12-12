//! The activation boundary, reusing the orchestrator's `Trigger` trait
//! (`myna_orchestrator::trigger`) unchanged. The desktop portal registers the
//! global shortcut and pokes the daemon ([`portal`]); a desktop custom
//! shortcut or `myna.toggle` can still poke it through the control socket
//! ([`control::ControlTrigger`]). `ScriptedTrigger` (orchestrator) is the
//! hermetic fixture.

pub mod control;
pub mod portal;

pub use myna_orchestrator::{Trigger, TriggerEdge};
