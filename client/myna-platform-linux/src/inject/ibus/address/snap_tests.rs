//! The address search as a snap's daemon sees it: a private home, the real
//! one named by `SNAP_REAL_HOME`.

use std::collections::HashMap;

use super::tests::{fake_address_file, temp_dir};
use super::*;

/// Under confinement the real home comes from snapd, not the user
/// database: an SSSD/AD account has no /etc/passwd line, and NSS does not
/// resolve it inside the snap either.
#[test]
fn snap_finds_address_under_real_home_of_nss_only_user() {
    let root = temp_dir("nss-only");
    let real_home = root.join("first.last@example.com");
    let snap_home = real_home.join("snap/myna/x1");
    let file = fake_address_file(
        &real_home.join(".config/ibus/bus"),
        "abc-unix-wayland-0",
        "real",
    );
    let vars: HashMap<&str, String> = HashMap::from([
        ("HOME", snap_home.display().to_string()),
        (
            "XDG_CONFIG_HOME",
            real_home
                .join("snap/myna/common/.config")
                .display()
                .to_string(),
        ),
        ("SNAP_REAL_HOME", real_home.display().to_string()),
        ("WAYLAND_DISPLAY", "wayland-0".to_owned()),
    ]);

    let addr = discover_address_in(&|k| vars.get(k).cloned()).unwrap();

    let want = std::fs::read_to_string(&file).unwrap();
    assert!(want.contains(&addr), "{addr} not from {}", file.display());
    drop(std::fs::remove_dir_all(&root));
}

/// Naming only the first dir pointed at the snap-private one, which never
/// holds the file, and hid that the real home was not searched at all.
#[test]
fn missing_address_names_every_dir_searched() {
    let vars: HashMap<&str, String> = HashMap::from([
        ("XDG_CONFIG_HOME", "/nonexistent/common/.config".to_owned()),
        ("HOME", "/nonexistent/x1".to_owned()),
        ("SNAP_REAL_HOME", "/nonexistent/real".to_owned()),
    ]);

    let err = discover_address_in(&|k| vars.get(k).cloned())
        .unwrap_err()
        .to_string();

    for dir in [
        "/nonexistent/common/.config/ibus/bus",
        "/nonexistent/x1/.config/ibus/bus",
        "/nonexistent/real/.config/ibus/bus",
    ] {
        assert!(err.contains(dir), "{dir} missing from: {err}");
    }
}
