//! `myna.config` as the snap ships it: the real wrapper script, the real
//! gsettings binary and the real compiled schema, run under the environment
//! snapcraft.yaml declares. Assertions are on the store the user is left with,
//! not on the argv the wrapper builds - argv can be right against a schema
//! that no longer exists.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// A $SNAP tree holding everything `myna.config` reaches for at runtime: the
/// wrapper, gsettings, and the schema compiled the way the build compiles it.
struct TestSnap(PathBuf);

impl TestSnap {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/myna-config-snap-tests")
            .join(format!(
                "{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
        let schemas = root.join("usr/share/glib-2.0/schemas");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::create_dir_all(root.join("common/.config")).unwrap();
        std::fs::create_dir_all(root.join("shadow-path")).unwrap();
        std::fs::create_dir_all(&schemas).unwrap();

        std::fs::copy(
            repository_root().join("myna-snap/scripts/myna-config"),
            root.join("bin/myna-config"),
        )
        .unwrap();
        std::os::unix::fs::symlink(program_on_path("gsettings"), root.join("usr/bin/gsettings"))
            .unwrap();
        // The only gsettings on PATH refuses to run, so the wrapper has to
        // reach the one inside the snap by its $SNAP-relative path.
        let shadow = root.join("shadow-path/gsettings");
        std::fs::write(
            &shadow,
            "#!/bin/sh\necho 'shadowed gsettings' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&shadow, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::copy(schema_source(), schemas.join(SCHEMA_FILE)).unwrap();
        assert!(
            Command::new("glib-compile-schemas")
                .arg(&schemas)
                .status()
                .unwrap()
                .success(),
            "the shipped schema must compile"
        );

        Self(root)
    }

    /// Runs the wrapper with only what snapcraft.yaml declares - no host
    /// environment, so a schema or backend the snap does not carry cannot
    /// leak in from the machine running the test.
    fn run(&self, arguments: &[&str]) -> Output {
        let mut command = Command::new(self.0.join("bin/myna-config"));
        command
            .args(arguments)
            .env_clear()
            .env("SNAP", &self.0)
            .env("PATH", self.0.join("shadow-path"));
        for (key, value) in packaged_environment() {
            command.env(key, self.expand(&value));
        }
        command.output().unwrap()
    }

    /// snapd's variables, as snapd would expand them. $SNAP_USER_COMMON first:
    /// it has $SNAP as a prefix.
    fn expand(&self, value: &str) -> String {
        let root = self.0.to_string_lossy();
        value
            .replace("$SNAP_USER_COMMON", &format!("{root}/common"))
            .replace("$SNAP", &root)
    }

    /// The snap-private keyfile store, as a user would find it on disk, sorted
    /// because glib writes keys in the order they were set. Empty until
    /// something is written.
    fn store(&self) -> Vec<String> {
        let keyfile =
            std::fs::read_to_string(self.0.join("common/.config/glib-2.0/settings/keyfile"))
                .ok()
                .unwrap_or_default();
        let mut lines: Vec<_> = keyfile.lines().map(str::to_owned).collect();
        lines.sort();
        lines
    }
}

impl Drop for TestSnap {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

const SCHEMA_FILE: &str = "com.canonical.Myna.Dictation.gschema.xml";

/// The checkout. `MYNA_REPO_ROOT` names it when `client/` runs as a copy of
/// its own, which is how cargo-mutants builds.
fn repository_root() -> PathBuf {
    std::env::var_os("MYNA_REPO_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

fn schema_source() -> PathBuf {
    repository_root()
        .join("client/data/glib-2.0/schemas")
        .join(SCHEMA_FILE)
}

fn snapcraft_yaml() -> String {
    std::fs::read_to_string(repository_root().join("myna-snap/snap/snapcraft.yaml")).unwrap()
}

fn program_on_path(program: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{program} must be installed to run the packaging tests"))
}

/// The `key: value` entries of one snapcraft.yaml mapping, given the line that
/// opens it and the indent of its entries. Comments are skipped; the block
/// ends at the first line indented less than its entries.
fn yaml_mapping(opening_line: &str, indent: &str) -> Vec<(String, String)> {
    let yaml = snapcraft_yaml();
    let body = yaml
        .split_once(opening_line)
        .unwrap_or_else(|| panic!("snapcraft.yaml no longer has `{}`", opening_line.trim()))
        .1;
    let entries: Vec<_> = body
        .lines()
        .take_while(|line| line.starts_with(indent))
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| {
            let (key, value) = line
                .trim()
                .split_once(": ")
                .expect("entries are plain `key: value` pairs");
            (key.to_owned(), value.to_owned())
        })
        .collect();
    assert!(!entries.is_empty(), "`{}` is empty", opening_line.trim());
    entries
}

/// What snapd sets for `myna.config`: the snap-wide block plus the
/// `&settings-env` anchor the config app aliases.
fn packaged_environment() -> Vec<(String, String)> {
    let mut environment = yaml_mapping("\nenvironment:\n", "  ");
    environment.extend(packaged_settings_env());
    environment
}

fn packaged_settings_env() -> Vec<(String, String)> {
    yaml_mapping("      <<: &settings-env\n", "        ")
}

fn schema_keys() -> Vec<String> {
    std::fs::read_to_string(schema_source())
        .unwrap()
        .split("<key name=\"")
        .skip(1)
        .map(|tail| tail.split_once('"').unwrap().0.to_owned())
        .collect()
}

#[test]
fn bare_snap_config_lists_every_key_the_shipped_schema_declares() {
    let snap = TestSnap::new();

    let output = snap.run(&[]);

    assert!(output.status.success(), "{output:?}");
    let listing = String::from_utf8(output.stdout).unwrap();
    for key in schema_keys() {
        assert!(listing.contains(&key), "{key} missing from:\n{listing}");
    }
}

#[test]
fn snap_config_writes_through_to_the_snap_private_keyfile() {
    let snap = TestSnap::new();

    // Bare, unquoted, for a string-typed key: the wrapper leans on gsettings
    // falling back to string parsing when GVariant parsing fails.
    assert!(snap.run(&["set", "language", "en"]).status.success());
    assert!(snap.run(&["set", "hud-style", "ribbon"]).status.success());
    assert!(snap.run(&["set", "silence-timeout", "45"]).status.success());

    assert_eq!(
        snap.store(),
        [
            "[com/canonical/myna/dictation]",
            "hud-style='ribbon'",
            "language='en'",
            "silence-timeout=45",
        ]
    );
    assert_eq!(
        String::from_utf8(snap.run(&["get", "language"]).stdout).unwrap(),
        "'en'\n"
    );

    assert!(snap.run(&["reset", "language"]).status.success());
    assert_eq!(
        String::from_utf8(snap.run(&["get", "language"]).stdout).unwrap(),
        "''\n",
        "reset must fall back to the schema default"
    );
}

#[test]
fn snap_config_refuses_what_the_shipped_schema_refuses() {
    let snap = TestSnap::new();

    for arguments in [
        &["set", "hud-style", "vumetre"][..], // outside the enum
        &["set", "hud-styl", "ribbon"][..],   // no such key
    ] {
        let output = snap.run(arguments);
        assert!(!output.status.success(), "{arguments:?} should fail");
    }
    assert!(
        snap.store().is_empty(),
        "a rejected write must leave no store"
    );
}

#[test]
fn unlisted_verbs_pass_through_to_gsettings() {
    let snap = TestSnap::new();

    let output = snap.run(&["list-schemas"]);

    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("com.canonical.Myna.Dictation"));
}

/// The store the tests above write to is only the user's store if snapcraft
/// says so: keyfile, and COMMON rather than per-revision DATA that `snap
/// revert` would roll back.
#[test]
fn packaged_settings_env_pins_the_snap_private_keyfile_store() {
    let settings_env = packaged_settings_env();
    let settings_env: Vec<_> = settings_env
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();

    assert_eq!(
        settings_env,
        [
            ("GSETTINGS_BACKEND", "keyfile"),
            ("XDG_CONFIG_HOME", "$SNAP_USER_COMMON/.config"),
        ]
    );
}

/// One app's block in snapcraft.yaml: its entries (four spaces and deeper)
/// and the comments between apps, up to the next two-space key.
fn app_block(name: &str) -> String {
    let yaml = snapcraft_yaml();
    let opening = format!("\n  {name}:\n");
    let body = yaml
        .split_once(&opening)
        .unwrap_or_else(|| panic!("snapcraft.yaml no longer declares the {name} app"))
        .1;
    let mut block = String::new();
    for line in body.lines() {
        if !line.is_empty() && !line.starts_with("    ") && !line.starts_with("  #") {
            break;
        }
        block.push_str(line);
        block.push('\n');
    }
    block
}

/// The gsettings wrapper is still the snap's `myna.config`, and it is still
/// the only app without an extension or plugs: it runs as a plain command.
#[test]
fn the_config_app_stays_the_gsettings_wrapper() {
    let yaml = snapcraft_yaml();
    assert!(yaml.contains("\"myna-config\": bin/myna-config"));
    let config_app = app_block("config");
    assert!(config_app.contains("command: bin/myna-config"));
    assert!(config_app.contains("environment: *settings-env"));
    assert!(!config_app.contains("extensions:"));
    assert!(!config_app.contains("plugs:"));
}

/// The Settings UI ships confined, from the crate the deb builds, as a
/// second binary: the wrapper keeps bin/myna-config.
#[test]
fn the_snap_ships_the_confined_settings_app() {
    let settings = app_block("settings");
    assert!(
        settings.contains("command: bin/myna-settings"),
        "{settings}"
    );
    assert!(settings.contains("extensions: [gnome]"), "{settings}");
    assert!(settings.contains("<<: *settings-env"), "{settings}");
    assert!(
        settings.contains("XDG_DATA_DIRS: \"$SNAP/usr/share:$XDG_DATA_DIRS\""),
        "{settings}"
    );
    for plug in [
        "wayland",
        "x11",
        "desktop",
        "desktop-legacy",
        "pipewire",
        "backend",
    ] {
        assert!(
            settings.contains(&format!("      - {plug}")),
            "the settings app lost its {plug} plug:\n{settings}"
        );
    }
    assert!(settings.contains("slots:\n      - settings"), "{settings}");
}

/// One crate, two builds: the UI is built with the confined feature and
/// renamed in place, so the client part never ships an unconfined Settings.
#[test]
fn the_client_part_builds_settings_confined_and_renames_it() {
    let yaml = snapcraft_yaml();

    assert!(
        yaml.contains(
            "cargo install -f --locked --path myna-config --features confined --bin myna-config"
        ),
        "the settings build must name the confined feature"
    );
    assert!(
        yaml.contains(
            "mv \"$CRAFT_PART_INSTALL/bin/myna-config\" \"$CRAFT_PART_INSTALL/bin/myna-settings\""
        ),
        "the confined binary must not collide with the scripts part's wrapper"
    );
    assert!(
        yaml.contains("bin/myna-captions bin/myna-settings usr/bin/*"),
        "the ELF sweep must keep the settings binary"
    );
    assert!(
        !yaml.contains("cargo install -f --locked --path myna-config --root"),
        "no unconfined Settings may be installed"
    );
    assert!(yaml.contains("- blueprint-compiler"), "build.rs needs it");
}

/// A confined GtkApplication owns its name; the desktop entry starts it and
/// names the same class.
#[test]
fn the_settings_slot_and_desktop_entry_name_the_confined_app() {
    let yaml = snapcraft_yaml();
    assert!(
        yaml.contains(
            "  settings:\n    interface: dbus\n    bus: session\n    name: com.canonical.Myna.Settings\n"
        ),
        "the settings dbus slot is missing"
    );

    let desktop =
        std::fs::read_to_string(repository_root().join("myna-snap/snap/gui/settings.desktop"))
            .expect("the settings desktop entry");
    for line in [
        "Name=Myna",
        "Exec=myna.settings",
        "Icon=${SNAP}/meta/gui/myna.svg",
        "StartupWMClass=com.canonical.Myna.Settings",
        "Actions=Toggle;",
    ] {
        assert!(desktop.contains(line), "{line:?} missing from:\n{desktop}");
    }
    assert!(
        desktop
            .contains("[Desktop Action Toggle]\nName=Start or Stop Dictation\nExec=myna.toggle\n"),
        "the grid entry must start dictation from its action:\n{desktop}"
    );
    for icon in ["myna.svg", "com.canonical.Myna.Config.svg"] {
        assert!(
            repository_root()
                .join("myna-snap/snap/gui")
                .join(icon)
                .is_file(),
            "the snap ships {icon} in meta/gui"
        );
    }
}

/// The confined app's own catalogs are compiled into the snap, like the
/// desktop's and the orchestrator's.
#[test]
fn the_snap_compiles_the_settings_catalogs() {
    let yaml = snapcraft_yaml();
    assert!(
        yaml.contains(
            "for po in myna-desktop/po/*.po myna-orchestrator/po/*.po myna-config/po/*.po;"
        ),
        "the settings translations are not compiled"
    );
}
