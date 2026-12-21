#![expect(
    clippy::expect_used,
    reason = "build script panics on broken build environment"
)]
use std::env;
use std::path::PathBuf;

#[path = "build/snap_channels.rs"]
mod snap_channels;
#[path = "../build-support/version.rs"]
mod version;

fn main() {
    version::emit();
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    snap_channels::emit(&manifest_dir);
}
