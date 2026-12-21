//! Everything that knows Myna is a snap: snapd's REST API, the `snap` and
//! `modelctl` commands, the pkexec executor, the channel Settings installs
//! from and the user service's unit name. The rest of the crate speaks
//! [`crate::runtime::PackageRuntime`].

pub mod apply_plan;
pub mod backend;
pub mod connections;
pub mod daemon;
pub mod install;
pub mod modelctl;
pub mod snapd_client;
pub mod store;
pub mod store_sizes;
pub mod system_configurator;
