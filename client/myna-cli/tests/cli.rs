//! The `myna` binary, driven the way a person or a script drives it: through
//! its command line, a settings store, a provider directory and a session bus,
//! each private to the test.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unused_self,
    reason = "integration test helpers"
)]

use std::io::BufRead as _;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tempfile::TempDir;

/// A scratch machine: its own settings store, schema directory and runtime
/// directory. Nothing leaks in from the environment the suite runs in.
struct Machine {
    dir: TempDir,
    bus: Option<String>,
}

impl Machine {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let schemas = dir.path().join("schemas");
        std::fs::create_dir(&schemas).unwrap();
        let compiled = Command::new("glib-compile-schemas")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../data/glib-2.0/schemas"
            ))
            .arg("--targetdir")
            .arg(&schemas)
            .status()
            .expect("glib-compile-schemas is installed where the suites run");
        assert!(compiled.success());
        for sub in ["config", "run"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        Self { dir, bus: None }
    }

    fn myna(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_myna"));
        command
            .args(args)
            .env_clear()
            // cargo llvm-cov collects the child's profile only through this.
            .envs(std::env::vars_os().filter(|(k, _)| k == "LLVM_PROFILE_FILE"))
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_RUNTIME_DIR", self.dir.path().join("run"))
            .env("GSETTINGS_SCHEMA_DIR", self.dir.path().join("schemas"))
            .env("GSETTINGS_BACKEND", "keyfile");
        if let Some(bus) = &self.bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        command.output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (Value, i32) {
        let mut all = args.to_vec();
        all.push("--json");
        let out = self.myna(&all);
        let value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{all:?}: stdout is not JSON ({e}): {out:?}"));
        (value, out.status.code().unwrap())
    }
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn help_lists_the_commands_and_unknown_ones_exit_2() {
    let m = Machine::new();
    let help = text(&m.myna(&["--help"]));
    for name in ["config", "status", "toggle", "devices", "models", "testbed"] {
        assert!(help.contains(name), "{name} missing from:\n{help}");
    }
    let unknown = m.myna(&["frobnicate"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(m.myna(&["config", "--help"]).status.success());
    assert!(text(&m.myna(&["--version"])).starts_with("myna "));
}

#[test]
fn config_round_trips_through_the_keyfile() {
    let m = Machine::new();
    let (got, code) = m.json(&["config", "get", "language"]);
    assert_eq!(code, 0);
    assert_eq!(got["schema_version"], 1);
    assert_eq!(got["command"], "config.get");
    assert_eq!(got["entry"]["set"], false);
    let default = got["entry"]["default"].clone();

    let (set, code) = m.json(&["config", "set", "language", "fr"]);
    assert_eq!(code, 0, "{set}");
    assert_eq!(set["entry"]["value"], "fr");
    assert_eq!(set["entry"]["set"], true);
    assert_eq!(text(&m.myna(&["config", "get", "language"])), "fr\n");
    let keyfile = std::fs::read_to_string(m.dir.path().join("config/glib-2.0/settings/keyfile"))
        .expect("the store is the XDG keyfile");
    assert!(keyfile.contains("language='fr'"), "{keyfile}");

    let (reset, code) = m.json(&["config", "reset", "language"]);
    assert_eq!(code, 0);
    assert_eq!(reset["entry"]["value"], default);
    assert_eq!(reset["entry"]["set"], false);
}

#[test]
fn config_takes_typed_values_and_refuses_bad_ones() {
    let m = Machine::new();
    assert_eq!(m.json(&["config", "set", "sounds", "false"]).1, 0);
    let (silence, _) = m.json(&["config", "set", "silence-timeout", "30"]);
    assert_eq!(silence["entry"]["value"], 30);
    let (vocab, _) = m.json(&["config", "set", "vocabulary", "['Siobhan', 'Ada']"]);
    assert_eq!(
        vocab["entry"]["value"],
        serde_json::json!(["Siobhan", "Ada"])
    );

    let (bad_enum, code) = m.json(&["config", "set", "hud-style", "nonsense"]);
    assert_eq!(code, 1);
    assert_eq!(bad_enum["error"]["code"], "bad_value");
    let (bad_type, code) = m.json(&["config", "set", "sounds", "maybe"]);
    assert_eq!((code, &bad_type["error"]["code"]), (1, &"bad_value".into()));
    let (unknown, code) = m.json(&["config", "get", "no-such-key"]);
    assert_eq!(
        (code, &unknown["error"]["code"]),
        (1, &"unknown_key".into())
    );
    assert_eq!(
        m.myna(&["config", "set", "language"]).status.code(),
        Some(2)
    );
}

#[test]
fn config_list_marks_what_was_set_and_reset_all_clears_it() {
    let m = Machine::new();
    m.myna(&["config", "set", "language", "de"]);
    let list = text(&m.myna(&["config", "list"]));
    assert!(list.contains("* language de"), "{list}");
    assert!(list.contains("  sounds "), "{list}");
    let (all, _) = m.json(&["config", "list"]);
    let keys = all["keys"].as_array().unwrap();
    assert!(keys.len() > 10);
    assert!(
        keys.iter()
            .any(|k| k["key"] == "language" && k["set"] == true)
    );

    assert_eq!(m.myna(&["config", "reset", "--all"]).status.code(), Some(0));
    let (after, _) = m.json(&["config", "get", "language"]);
    assert_eq!(after["entry"]["set"], false);
}

#[test]
fn config_without_the_schema_says_so() {
    let m = Machine::new();
    std::fs::remove_dir_all(m.dir.path().join("schemas")).unwrap();
    let (error, code) = m.json(&["config", "list"]);
    assert_eq!((code, &error["error"]["code"]), (1, &"no_schema".into()));
}

fn provider(root: &Path, id: &str, role: Option<&str>) -> UnixListener {
    let share = root.join(id);
    std::fs::create_dir_all(&share).unwrap();
    let listener = UnixListener::bind(share.join("p.sock")).unwrap();
    let role = role.map(|r| format!("ROLE={r}\n")).unwrap_or_default();
    std::fs::write(
        share.join("provider.env"),
        format!("PROVIDER_ID={id}\nUNIX_SOCKET=p.sock\n{role}"),
    )
    .unwrap();
    listener
}

#[test]
fn models_lists_providers_by_neutral_id_and_role() {
    let m = Machine::new();
    let providers = m.dir.path().join("providers");
    let _speech = provider(&providers, "whisper", None);
    let _text = provider(&providers, "text-cleanup", Some("text"));
    let flag = providers.to_str().unwrap();

    let (out, code) = m.json(&["models", "--provider-dir", flag]);
    assert_eq!(code, 0);
    let models = out["models"].as_array().unwrap();
    let pairs: Vec<_> = models
        .iter()
        .map(|m| (m["id"].as_str().unwrap(), m["role"].as_str().unwrap()))
        .collect();
    assert_eq!(pairs, [("whisper", "speech"), ("text-cleanup", "text")]);
    assert!(
        models[0]["socket"]
            .as_str()
            .unwrap()
            .ends_with("whisper/p.sock")
    );

    let human = text(&m.myna(&["models", "--provider-dir", flag]));
    assert!(human.contains("speech\twhisper\t"), "{human}");
}

#[test]
fn models_find_providers_under_the_runtime_directory() {
    let m = Machine::new();
    let _p = provider(&m.dir.path().join("run/myna/providers"), "parakeet", None);
    let (out, _) = m.json(&["models"]);
    assert_eq!(out["models"][0]["id"], "parakeet");
    let (none, _) = Machine::new().json(&["models"]);
    assert_eq!(none["models"], serde_json::json!([]));
}

/// A private session bus, like `myna-freedesktop`'s test harness.
struct Bus(Child, std::path::PathBuf);

impl Drop for Bus {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
        drop(std::fs::remove_file(&self.1));
    }
}

fn bus(dir: &Path) -> (Bus, String) {
    let config = dir.join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context='default'><allow send_destination='*' eavesdrop='true'/>\
             <allow eavesdrop='true'/><allow own='*'/></policy></busconfig>",
            dir.join("run").display()
        ),
    )
    .unwrap();
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon is installed where the suites run");
    let mut address = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Bus(child, config), address.trim().to_owned())
}

struct Fake {
    calls: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "com.canonical.Myna.Dictation")]
impl Fake {
    fn toggle(&self) {
        self.calls.lock().unwrap().push("Toggle".into());
    }

    fn toggle_setup(&self, id: &str) {
        self.calls.lock().unwrap().push(format!("ToggleSetup {id}"));
    }

    #[zbus(property)]
    fn state(&self) -> String {
        "idle".into()
    }

    #[zbus(property)]
    fn status_message(&self) -> String {
        "Loading the model".into()
    }

    #[zbus(property)]
    fn activation(&self) -> String {
        "portal".into()
    }

    #[zbus(property)]
    fn packaging(&self) -> String {
        r#"{"kind":"native"}"#.into()
    }
}

async fn serve(address: &str) -> (zbus::Connection, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let connection = zbus::connection::Builder::address(address)
        .unwrap()
        .name("com.canonical.Myna.Dictation")
        .unwrap()
        .serve_at(
            "/com/canonical/Myna/Dictation",
            Fake {
                calls: Arc::clone(&calls),
            },
        )
        .unwrap()
        .build()
        .await
        .unwrap();
    (connection, calls)
}

#[tokio::test(flavor = "multi_thread")]
async fn toggle_reaches_the_daemon_and_names_a_setup() {
    let mut m = Machine::new();
    let (_bus, address) = bus(m.dir.path());
    m.bus = Some(address.clone());
    let (_daemon, calls) = serve(&address).await;

    let (out, code) = m.json(&["toggle"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["command"], "toggle");
    assert_eq!(out["toggled"], true);
    assert_eq!(m.myna(&["toggle", "work"]).status.code(), Some(0));
    assert_eq!(*calls.lock().unwrap(), ["Toggle", "ToggleSetup work"]);
}

#[test]
fn toggle_without_a_daemon_fails_with_a_code() {
    let mut m = Machine::new();
    let (_bus, address) = bus(m.dir.path());
    m.bus = Some(address);
    let (out, code) = m.json(&["toggle"]);
    assert_eq!(code, 1);
    assert_eq!(out["error"]["code"], "daemon_unreachable");
    let human = m.myna(&["toggle"]);
    assert!(String::from_utf8_lossy(&human.stderr).contains("cannot reach the myna daemon"));
}

#[tokio::test(flavor = "multi_thread")]
async fn status_reports_the_daemon_the_providers_and_the_store() {
    let mut m = Machine::new();
    let (_bus, address) = bus(m.dir.path());
    m.bus = Some(address.clone());
    let providers = m.dir.path().join("providers");
    let _p = provider(&providers, "whisper", None);
    let flag = providers.to_str().unwrap();

    let (down, code) = m.json(&["status", "--provider-dir", flag]);
    assert_eq!(code, 0, "a daemon that is not running is an answer");
    assert_eq!(down["daemon"]["reachable"], false);

    let (_daemon, _calls) = serve(&address).await;
    let (up, _) = m.json(&["status", "--provider-dir", flag]);
    assert_eq!(up["schema_version"], 1);
    assert_eq!(up["daemon"]["reachable"], true);
    assert_eq!(up["daemon"]["state"], "idle");
    assert_eq!(up["daemon"]["status_message"], "Loading the model");
    assert_eq!(up["daemon"]["packaging"]["kind"], "native");
    assert_eq!(up["providers"][0]["id"], "whisper");
    assert!(
        up["store"]["path"]
            .as_str()
            .unwrap()
            .ends_with("glib-2.0/settings/keyfile")
    );

    let human = text(&m.myna(&["status", "--provider-dir", flag]));
    assert!(
        human.contains("idle") && human.contains("Loading the model"),
        "{human}"
    );
}

#[test]
fn devices_lists_the_virtual_microphone_of_the_gated_lane() {
    if std::env::var_os("MYNA_PIPEWIRE_TESTS").is_none() {
        eprintln!("skipped: set MYNA_PIPEWIRE_TESTS=1 (dev/gated-tests.sh)");
        return;
    }
    let m = Machine::new();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_myna"));
    command
        .args(["devices", "--json"])
        .env("XDG_RUNTIME_DIR", runtime);
    let out = command.output().unwrap();
    drop(m);
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<&str> = value["devices"]
        .as_array()
        .unwrap_or_else(|| panic!("no device list: {value}"))
        .iter()
        .map(|d| d["node_name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"myna-virtual-mic"), "{names:?}");
}
