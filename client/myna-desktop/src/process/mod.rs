//! Processing between the speech model and the field: the active graph's
//! steps, run by the text models connected providers serve
//! (`myna_providers::text`).

pub mod deliver;
pub mod providers;

pub use myna_providers::pipeline;
