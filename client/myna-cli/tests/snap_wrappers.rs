//! The snap's `myna.config`, `myna.status` and `myna.toggle` wrappers as the snap ships
//! them: the real script and the real `myna` binary over the real compiled
//! schema, run under the environment snapcraft.yaml declares. Assertions are on the store the user is left with,
//! not on the argv the wrapper builds - argv can be right against a schema
//! that no longer exists.

#![expect(clippy::panic, reason = "integration test helpers")]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// A $SNAP tree holding everything `myna.config` reaches for at runtime: the
/// wrapper, `myna`, and the schema compiled the way the build compiles it.
struct TestSnap(PathBuf);

impl TestSnap {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/myna-cli-snap-tests")
            .join(format!(
                "{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
        let schemas = root.join("usr/share/glib-2.0/schemas");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("common/.config")).unwrap();
        std::fs::create_dir_all(&schemas).unwrap();

        link_executable(
            &repository_root().join("myna-snap/scripts/myna-config"),
            &root.join("bin/myna-config"),
        );
        link_executable(
            Path::new(env!("CARGO_BIN_EXE_myna")),
            &root.join("bin/myna"),
        );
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
        self.run_script("myna-config", arguments)
    }

    fn run_script(&self, script: &str, arguments: &[&str]) -> Output {
        let mut command = Command::new(self.0.join("bin").join(script));
        command
            .args(arguments)
            .env_clear()
            // cargo llvm-cov collects the child's profile only through this.
            .envs(std::env::vars_os().filter(|(k, _)| k == "LLVM_PROFILE_FILE"))
            .env("SNAP_DATA", self.0.join("data"))
            .env("SNAP", &self.0)
            .env("PATH", "/nonexistent");
        for (key, value) in packaged_environment() {
            command.env(key, self.expand(&value));
        }
        command.output().unwrap()
    }

    /// snapd's variables, as snapd would expand them. $`SNAP_USER_COMMON` first:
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

/// Puts an executable in the snap without writing to it. A copy leaves a write
/// fd open in any child another test thread forks meanwhile, and exec of the
/// copy fails with "Text file busy" until that child execs
/// (rust-lang/rust#114554); a link is never opened for writing.
fn link_executable(source: &Path, destination: &Path) {
    if std::fs::hard_link(source, destination).is_err() {
        std::os::unix::fs::symlink(std::fs::canonicalize(source).unwrap(), destination).unwrap();
    }
}

const SCHEMA_FILE: &str = "com.canonical.Myna.Dictation.gschema.xml";

/// The checkout. `MYNA_REPO_ROOT` names it when `client/` runs as a copy of
/// its own, which is how cargo-mutants builds.
fn repository_root() -> PathBuf {
    std::env::var_os("MYNA_REPO_ROOT").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        PathBuf::from,
    )
}

fn schema_source() -> PathBuf {
    repository_root()
        .join("client/data/glib-2.0/schemas")
        .join(SCHEMA_FILE)
}

fn snapcraft_yaml() -> String {
    std::fs::read_to_string(repository_root().join("myna-snap/snap/snapcraft.yaml")).unwrap()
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

/// Building a snap while other threads fork must not leave an executable
/// another process still holds open for writing: the wrapper's `exec myna`
/// would fail with "Text file busy" (rust-lang/rust#114554). The forked
/// children are held a moment before their exec, as a loaded machine does.
#[test]
#[expect(unsafe_code, reason = "pre_exec holds a forked child before its exec")]
fn a_snap_built_while_other_threads_fork_still_runs() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let stop = Arc::new(AtomicBool::new(false));
    let forkers: Vec<_> = (0..12)
        .map(|_| {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                use std::os::unix::process::CommandExt;
                while !stop.load(Ordering::Relaxed) {
                    let mut child = Command::new("/bin/true");
                    // SAFETY: the closure only sleeps.
                    unsafe {
                        child.pre_exec(|| {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            Ok(())
                        });
                    }
                    drop(child.status());
                }
            })
        })
        .collect();
    let builders: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(|| {
                for _ in 0..25 {
                    let snap = TestSnap::new();
                    let output = snap.run(&[]);
                    assert!(output.status.success(), "{output:?}");
                }
            })
        })
        .collect();

    let built: Vec<_> = builders
        .into_iter()
        .map(std::thread::JoinHandle::join)
        .collect();
    stop.store(true, Ordering::Relaxed);
    for forker in forkers {
        forker.join().unwrap();
    }
    for result in built {
        result.unwrap();
    }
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

    // Bare, unquoted, for a string-typed key.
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
        "en\n"
    );

    assert!(snap.run(&["reset", "language"]).status.success());
    assert_eq!(
        String::from_utf8(snap.run(&["get", "language"]).stdout).unwrap(),
        "\n",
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
fn snap_status_reads_the_backend_share_under_snap_data() {
    let snap = TestSnap::new();
    // A unix socket path is short; the snap tree lives under target/.
    let short = tempfile::TempDir::new().unwrap();
    std::os::unix::fs::symlink(short.path(), snap.0.join("data")).unwrap();
    let share = short.path().join("backend/whisper");
    std::fs::create_dir_all(&share).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(share.join("p.sock")).unwrap();
    std::fs::write(
        share.join("provider.env"),
        "PROVIDER_ID=whisper\nUNIX_SOCKET=p.sock\n",
    )
    .unwrap();
    link_executable(
        &repository_root().join("myna-snap/scripts/myna-status"),
        &snap.0.join("bin/myna-status"),
    );

    let output = snap.run_script("myna-status", &["--json"]);

    assert!(output.status.success(), "{output:?}");
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["providers"][0]["id"], "whisper");
}

#[test]
fn snap_toggle_is_the_cli_toggle() {
    let yaml = snapcraft_yaml();
    let toggle = yaml.split_once("\n  toggle:\n").unwrap().1;
    assert_eq!(
        toggle.lines().next().unwrap().trim(),
        "command: bin/myna-toggle"
    );
    let wrapper =
        std::fs::read_to_string(repository_root().join("myna-snap/scripts/myna-toggle")).unwrap();
    assert_eq!(
        wrapper.lines().last(),
        Some(r#"exec "$SNAP/bin/myna" toggle "$@""#)
    );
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
