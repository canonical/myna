//! What the snap's manifest says about the settings UI host and the voice
//! offers. (The `myna.config` wrapper itself is proven in
//! `client/myna-cli/tests/snap_wrappers.rs`.)

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::path::{Path, PathBuf};

/// The checkout. `MYNA_REPO_ROOT` names it when `client/` runs as a copy of
/// its own, which is how cargo-mutants builds.
fn repository_root() -> PathBuf {
    std::env::var_os("MYNA_REPO_ROOT").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        PathBuf::from,
    )
}

fn snapcraft_yaml() -> String {
    std::fs::read_to_string(repository_root().join("myna-snap/snap/snapcraft.yaml")).unwrap()
}

#[test]
fn snap_build_keeps_the_native_ui_host_only() {
    let yaml = snapcraft_yaml();

    assert!(!yaml.contains("cargo install -f --locked --path myna-config"));
    assert!(!yaml.contains("bin/myna-config-gtk"));
    assert!(yaml.contains("\"myna-config\": bin/myna-config"));
    let config_app = yaml
        .split_once("\n  config:\n")
        .unwrap()
        .1
        .split_once("\n  # The testbed CLI")
        .unwrap()
        .0;
    assert!(config_app.contains("environment: *settings-env"));
    assert!(!config_app.contains("extensions:"));
    assert!(!config_app.contains("plugs:"));
}

/// The offers are the voice snap's components and each voice is pinned, so
/// an install never names one the store does not have.
#[test]
fn every_voice_offer_is_a_component_of_the_voice_snap() {
    let root = repository_root();
    let manifest = std::fs::read_to_string(root.join("piper-snap/snap/snapcraft.yaml")).unwrap();
    let pins =
        std::fs::read_to_string(root.join("server/src/myna/models/data/voice.json")).unwrap();
    let declared: Vec<&str> = manifest
        .lines()
        .skip_while(|line| *line != "components:")
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with(' '))
        .filter_map(|line| line.strip_prefix("  voice-")?.strip_suffix(':'))
        .collect();
    let offered: Vec<&str> = myna_control::voices::OFFERS
        .iter()
        .map(|o| o.component.strip_prefix("voice-").unwrap())
        .collect();
    assert_eq!(declared, offered);
    for offer in &myna_control::voices::OFFERS {
        let mention = format!("Piper voice {}", offer.id);
        assert!(manifest.contains(&mention), "{mention}");
        let onnx = format!("\"{}.onnx\"", offer.id);
        assert!(pins.contains(&onnx), "{} is not pinned", offer.id);
    }
}
