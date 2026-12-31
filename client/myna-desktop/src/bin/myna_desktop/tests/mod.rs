use std::time::Duration;

use tokio::sync::mpsc;

use myna_desktop::autostart::Autostart;
use myna_desktop::dbus::{PropertyValue, SharedBus};
use myna_desktop::shortcut::control::ControlTrigger;
use myna_desktop::shortcut::portal::{Binding, Phase, ShortcutStatus};
use myna_desktop::{AutoStop, Live, RunEnd, Trigger};
use myna_settings::SoundSet;

use super::activation::*;
use super::session::*;
use super::settings::*;
use super::*;

#[test]
fn a_setup_records_from_the_microphone_it_picked() {
    use myna_graphs::graphs::{Graph, Source};
    let mut picked = Graph::new("g", "G", vec![]);
    picked.source = Source::Mic {
        node: "usb-b".into(),
    };
    assert_eq!(
        press_microphone(None, Some(&picked)).as_deref(),
        Some("usb-b")
    );
    assert_eq!(
        press_microphone(Some("dbg"), Some(&picked)).as_deref(),
        Some("dbg")
    );
    let default = Graph::new("d", "D", vec![]);
    assert_eq!(press_microphone(None, Some(&default)), None);
    assert_eq!(press_microphone(None, None), None);
}

fn tmpdir(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "myna-i18n-init-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    drop(std::fs::remove_dir_all(&base));
    std::fs::create_dir_all(&base).expect("tmpdir");
    base
}

/// Write a real gettext catalog from a `.po` source using the system
/// `msgfmt`, so the test exercises the exact lookup path a shipped
/// `.mo` would. Skips (returns false) when `msgfmt` is unavailable.
fn compile_po(
    msgfmt: &str,
    po_dir: &std::path::Path,
    domain: &str,
    translations: &[(&str, &str)],
) -> bool {
    use std::fmt::Write as _;
    let po = po_dir.join(format!("{domain}.po"));
    let mut content =
        String::from("msgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\n");
    for (id, s) in translations {
        let id_esc = id.replace('\\', "\\\\").replace('"', "\\\"");
        let s_esc = s.replace('\\', "\\\\").replace('"', "\\\"");
        let _written = write!(content, "msgid \"{id_esc}\"\nmsgstr \"{s_esc}\"\n\n");
    }
    std::fs::create_dir_all(po_dir).expect("create po dir");
    std::fs::write(&po, content).expect("write po");

    let mo_dir = po_dir
        .parent()
        .expect("mo dir")
        .join("locale")
        .join("it")
        .join("LC_MESSAGES");
    std::fs::create_dir_all(&mo_dir).expect("create mo dir");
    let mo = mo_dir.join(format!("{domain}.mo"));
    Command::new(msgfmt)
        .arg(&po)
        .arg("-o")
        .arg(&mo)
        .status()
        .is_ok_and(|status| status.success())
}

/// Build a `it_IT.UTF-8` locale into `dir` without touching the system
/// (test-only plumbing; the app never sets LOCPATH). Returns false when
/// `localedef` is unavailable, so the test can skip on minimal hosts.
fn build_locale_into(dir: &std::path::Path) -> bool {
    std::fs::create_dir_all(dir).expect("locale parent dir");
    Command::new("localedef")
        .args(["--no-archive", "-i", "it_IT", "-f", "UTF-8"])
        .arg(dir.join("it_IT.UTF-8"))
        .status()
        .is_ok_and(|status| status.success())
}

/// The regression: the snap sets no `MYNA_DESKTOP_LOCALEDIR`, so both
/// catalogs must be found by real gettext through the default data dirs
/// (`XDG_DATA_DIRS`) — the same way the desktop catalog already works.
#[test]
fn both_domains_load_through_default_data_dirs() {
    if std::env::var_os("MYNA_TEST_I18N_CHILD").is_some() {
        init_i18n();
        assert_eq!(
            gettextrs::gettext("Listening"),
            "IT-LISTENING",
            "the desktop domain inits last, so plain gettext() hits its catalog"
        );
        assert_eq!(
            myna_orchestrator::i18n::tr("Model not reachable"),
            "IT-REACH",
            "the orchestrator catalog is reached through the same data dirs"
        );
        let args = std::collections::BTreeMap::from([("language".to_string(), "ko".to_string())]);
        assert_eq!(
            myna_orchestrator::failure::warning_headline(
                Some(myna_core::WARNING_UNSUPPORTED_LANGUAGE),
                Some(&args),
                "server english",
            ),
            "IT-NOLANG 한국어",
            "the notice is the catalog's sentence with the language put in"
        );
        assert_eq!(
            myna_orchestrator::failure::warning_headline(
                Some(myna_core::WARNING_GPU_UNAVAILABLE),
                None,
                "server english",
            ),
            "Using the CPU: GPU unavailable",
            "a sentence the catalog does not have falls back to English"
        );
        return;
    }
    let base = tmpdir("xdg");
    let msgfmt = std::env::var("MSGGFMT").unwrap_or_else(|_| "msgfmt".into());
    if !build_locale_into(&base.join("locales")) {
        eprintln!("skipping: localedef could not build it_IT.UTF-8");
        return;
    }
    if !compile_po(
        &msgfmt,
        &base.join("po"),
        "myna-desktop",
        &[("Listening", "IT-LISTENING")],
    ) {
        eprintln!("skipping: msgfmt could not compile the catalogs");
        return;
    }
    if !compile_po(
        &msgfmt,
        &base.join("po"),
        myna_orchestrator::i18n::GETTEXT_DOMAIN,
        &[
            ("Model not reachable", "IT-REACH"),
            (
                "Parakeet cannot follow {language}. Choose Whisper for it in Myna Settings.",
                "IT-NOLANG {language}",
            ),
        ],
    ) {
        eprintln!("skipping: msgfmt could not compile the catalogs");
        return;
    }

    let data_dir = base.join("share");
    // compile_po writes <domain>.mo into <base>/locale/<lang>/LC_MESSAGES/;
    // move that locale tree under the data dir so XDG_DATA_DIRS resolves it
    // exactly as a packaged snap would.
    std::fs::create_dir_all(&data_dir).expect("data dir");
    std::fs::rename(base.join("locale"), data_dir.join("locale")).expect("move locale tree");

    // LANGUAGE too, and it is not optional: gettext ranks it above LANG,
    // and a GNOME session sets it (`en_GB:en` here). Left in place the
    // catalog lookup asks for English, finds no `locale/en*`, and the
    // assertion below fails - on a developer's desktop only, never in a
    // container where nothing sets it.
    // Set the child's environment, never the parallel test process's.
    let status = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::both_domains_load_through_default_data_dirs",
        ])
        .env("MYNA_TEST_I18N_CHILD", "1")
        .env("LANG", "it_IT.UTF-8")
        .env_remove("LANGUAGE")
        .env_remove("LC_ALL")
        .env_remove("LC_MESSAGES")
        .env("LOCPATH", base.join("locales"))
        .env("XDG_DATA_DIRS", &data_dir)
        .status()
        .expect("run gettext probe in a child process");
    assert!(status.success(), "gettext probe: {status}");
}

fn args(v: &[&str]) -> std::iter::Peekable<impl Iterator<Item = String> + use<>> {
    v.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .into_iter()
        .peekable()
}

#[test]
fn providers_are_not_started_unless_asked() {
    let parsed = parse_args_from(args(&[])).expect("parses");
    assert_eq!(parsed.spawn_providers, None);
}

#[test]
fn spawned_providers_publish_in_the_runtime_directory() {
    let runtime = || Some(std::ffi::OsString::from("/run/user/1"));
    assert_eq!(
        spawn_published_dir(false, runtime(), None),
        Ok(PathBuf::from("/run/user/1/myna-spawned"))
    );
    assert_eq!(
        spawn_published_dir(false, runtime(), Some("com.canonical.Myna")),
        Ok(PathBuf::from(
            "/run/user/1/app/com.canonical.Myna/providers"
        ))
    );
}

fn env_of(
    pairs: &'static [(&'static str, &'static str)],
) -> impl Fn(&str) -> Option<std::ffi::OsString> {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| std::ffi::OsString::from(value))
    }
}

#[test]
fn the_spawn_flag_names_where_providers_start_and_publish() {
    let env = env_of(&[
        ("XDG_RUNTIME_DIR", "/run/user/1"),
        ("FLATPAK_ID", "com.x.App"),
    ]);
    let parsed = parse_args_in(
        args(&[
            "--spawn-providers",
            "/app/share/myna/providers",
            "--spawn-providers",
            "/app/engines",
        ]),
        env,
    )
    .expect("parses");
    assert_eq!(
        parsed.spawn_providers,
        Some((
            vec![
                PathBuf::from("/app/share/myna/providers"),
                PathBuf::from("/app/engines")
            ],
            PathBuf::from("/run/user/1/app/com.x.App/providers")
        ))
    );
    let env = env_of(&[]);
    let error = parse_args_in(args(&["--spawn-providers", "/d"]), env).unwrap_err();
    assert!(error.contains("XDG_RUNTIME_DIR"));
    let env = env_of(&[("XDG_RUNTIME_DIR", "/r")]);
    let error =
        parse_args_in(args(&["--spawn-providers", "/d", "--socket", "/s"]), env).unwrap_err();
    assert!(error.contains("alternatives"));
}

#[test]
fn spawned_providers_need_a_runtime_directory_and_no_fixed_socket() {
    assert!(
        spawn_published_dir(false, None, None)
            .unwrap_err()
            .contains("XDG_RUNTIME_DIR")
    );
    let empty = Some(std::ffi::OsString::new());
    assert!(spawn_published_dir(false, empty, None).is_err());
    let runtime = Some(std::ffi::OsString::from("/run/user/1"));
    assert!(
        spawn_published_dir(true, runtime, None)
            .unwrap_err()
            .contains("alternatives")
    );
}

#[test]
fn install_shortcut_requires_accel() {
    // Missing accel must fail — no default.
    let result = parse_args_from(args(&["--install-shortcut"]));
    assert!(
        result.is_err(),
        "--install-shortcut without accel should fail"
    );
    assert!(
        result
            .unwrap_err()
            .contains("--install-shortcut needs a value")
    );
}

#[test]
fn install_shortcut_with_accel_succeeds() {
    let result = parse_args_from(args(&["--install-shortcut", "<Super>t"]));
    assert!(
        result.is_ok(),
        "--install-shortcut with accel should succeed"
    );
    assert_eq!(
        result.unwrap().install_shortcut,
        Some("<Super>t".to_string())
    );
}

#[test]
fn install_shortcut_accel_not_consumed_as_next_flag() {
    // Accel that looks like a flag (starts with '-') should still be accepted
    // because --install-shortcut always consumes the next arg.
    let result = parse_args_from(args(&["--install-shortcut", "--not-a-flag"]));
    assert!(result.is_ok());
    assert_eq!(
        result.unwrap().install_shortcut,
        Some("--not-a-flag".to_string())
    );
}

// ── resolved-not-asked switches ─────────────────────────────────────────

#[test]
fn activation_defaults_to_unforced() {
    // No activation flag must stay `None` so `Resolved` — not the parser —
    // decides, and the same argv resolves differently packaged vs not.
    let a = parse_args_from(args(&["--socket", "/tmp/x.sock"])).unwrap();
    assert_eq!(a.activation, None);
}

/// Settings as they read on a machine where nobody set anything.
fn unset() -> myna_settings::Settings {
    myna_settings::Settings::default()
}

fn resolved(args: &Args, settings: &myna_settings::Settings) -> Resolved {
    Resolved::new(args, settings, None)
}

fn resolved_with(
    args: &Args,
    settings: &myna_settings::Settings,
    backend_streams: Option<bool>,
) -> Resolved {
    Resolved::new(args, settings, backend_streams)
}

#[test]
fn activation_defaults_to_the_portal() {
    let a = Args::default();
    assert_eq!(resolved(&a, &unset()).activation, Activation::Portal);
    // An explicit flag always wins over the default.
    let forced = Args {
        activation: Some(Activation::Stdin),
        ..Default::default()
    };
    assert_eq!(resolved(&forced, &unset()).activation, Activation::Stdin);
    let fallback = Args {
        activation: Some(Activation::Control),
        ..Default::default()
    };
    assert_eq!(
        resolved(&fallback, &unset()).activation,
        Activation::Control
    );
}

#[test]
fn activation_flags_choose_the_path() {
    let portal = parse_args_from(args(&["--socket", "/tmp/x.sock", "--portal"])).unwrap();
    assert_eq!(portal.activation, Some(Activation::Portal));
    let control = parse_args_from(args(&["--socket", "/tmp/x.sock", "--control"])).unwrap();
    assert_eq!(control.activation, Some(Activation::Control));
}

/// Unlike `language`, vocabulary has no argv override - it flows straight
/// from settings into `Resolved` and then into the live cell.
#[test]
fn vocabulary_flows_from_settings_into_resolved_and_live() {
    let settings = myna_settings::Settings {
        vocabulary: vec!["kernel".into(), "Siobhan".into()],
        ..Default::default()
    };
    let r = resolved(&Args::default(), &settings);
    assert_eq!(
        r.vocabulary,
        vec!["kernel".to_string(), "Siobhan".to_string()]
    );
    let live = LiveSettings::new(&r, Live::default());
    assert_eq!(live.vocabulary.get(), r.vocabulary);
}

#[test]
fn a_vocabulary_change_reaches_the_live_cell() {
    let live = LiveSettings::new(&resolved(&Args::default(), &unset()), Live::default());
    assert_eq!(live.vocabulary.get(), <[String; 0]>::default());
    let changed = myna_settings::Settings {
        vocabulary: vec!["Siobhan".into()],
        ..Default::default()
    };
    live.apply(&resolved(&Args::default(), &changed), "test");
    assert_eq!(live.vocabulary.get(), vec!["Siobhan".to_string()]);
}

#[test]
fn a_press_runs_the_setup_the_poke_named() {
    let poke = ControlTrigger::new().poke();
    let settings = myna_settings::Settings {
        processing: myna_graphs::graphs::Graphs::shipped(),
        ..Default::default()
    };
    let live = LiveSettings::new(&resolved(&Args::default(), &settings), Live::default())
        .with_requested(poke.requested());
    let id = |live: &LiveSettings| live.press_graph().map(|c| c.id);
    assert_eq!(
        id(&live).as_deref(),
        Some(myna_graphs::graphs::DEFAULT_PRESET)
    );
    poke.poke_setup(Some("clean-and-tidy".into()));
    assert_eq!(id(&live).as_deref(), Some("clean-and-tidy"));
    poke.poke();
    assert_eq!(
        id(&live).as_deref(),
        Some(myna_graphs::graphs::DEFAULT_PRESET)
    );
}

#[test]
fn a_flag_beats_the_setting() {
    let a = Args {
        language: Some("de".into()),
        activation: Some(Activation::Stdin),
        ..Default::default()
    };
    let settings = myna_settings::Settings {
        language: Some("en".into()),
        ..Default::default()
    };
    let r = resolved(&a, &settings);
    assert_eq!(r.language.as_deref(), Some("de"));
    assert_eq!(r.activation, Activation::Stdin);
    assert_eq!(
        resolved(&Args::default(), &settings).language.as_deref(),
        Some("en")
    );
}

/// Only a toggle activation gets the policy: the debug stdin trigger is
/// a hold in disguise. The portal and control socket both toggle.
#[test]
fn auto_stop_follows_the_activation_shape() {
    assert_eq!(
        resolve_auto_stop(Activation::Portal, 30),
        AutoStop::toggle(Duration::from_secs(30))
    );
    assert_eq!(
        resolve_auto_stop(Activation::Control, 0),
        AutoStop::toggle(Duration::ZERO)
    );
    assert_eq!(resolve_auto_stop(Activation::Stdin, 30), AutoStop::off());
    let a = Args {
        activation: Some(Activation::Control),
        ..Default::default()
    };
    let settings = myna_settings::Settings {
        silence_timeout: 45,
        ..Default::default()
    };
    assert_eq!(
        resolved(&a, &settings).auto_stop,
        AutoStop::toggle(Duration::from_secs(45))
    );
}

/// Turning sounds off in Settings silences the next cue, no restart.
#[test]
fn a_sounds_change_reaches_the_live_cell() {
    let live = LiveSettings::new(&resolved(&Args::default(), &unset()), Live::default());
    assert!(live.sounds.get(), "sounds are on out of the box");
    let off = myna_settings::Settings {
        sounds: false,
        ..Default::default()
    };
    live.settings_changed(&Args::default(), &off);
    assert!(!live.sounds.get());
}

/// A set picked in Settings reaches the cell the player reads at each
/// cue: the one the daemon handed it, not a copy.
#[test]
fn a_sound_set_change_reaches_the_players_cell() {
    let player_reads = Live::new(SoundSet::Myna);
    let live = LiveSettings::new(&resolved(&Args::default(), &unset()), player_reads.clone());
    let hum = myna_settings::Settings {
        sound_set: SoundSet::Hum,
        ..Default::default()
    };
    live.settings_changed(&Args::default(), &hum);
    assert_eq!(player_reads.get(), SoundSet::Hum);
}

/// A settings change lands in the live cell the controller reads, and an
/// unchanged resolution leaves it (and the journal) alone.
#[test]
fn a_silence_timeout_change_reaches_the_live_cell() {
    let a = Args {
        activation: Some(Activation::Control),
        ..Default::default()
    };
    let live = LiveSettings::new(&resolved(&a, &unset()), Live::default());
    assert_eq!(
        live.auto_stop.get(),
        AutoStop::toggle(Duration::from_secs(
            myna_settings::settings::DEFAULT_SILENCE_TIMEOUT_SECS.into()
        ))
    );
    let changed = myna_settings::Settings {
        silence_timeout: 5,
        ..Default::default()
    };
    live.apply(&resolved(&a, &changed), "test");
    assert_eq!(
        live.auto_stop.get(),
        AutoStop::toggle(Duration::from_secs(5))
    );
    live.apply(&resolved(&a, &changed), "test");
    assert_eq!(
        live.auto_stop.get(),
        AutoStop::toggle(Duration::from_secs(5))
    );
}

#[test]
fn conflicting_activation_flags_are_rejected() {
    // Last-one-wins would make `--control --stdin` look like it worked.
    let err =
        parse_args_from(args(&["--control", "--stdin", "--socket", "/tmp/x.sock"])).unwrap_err();
    assert!(err.contains("conflicting activation flags"), "{err}");
    // Repeating the same flag is harmless, not a conflict.
    assert!(parse_args_from(args(&["--control", "--control", "--socket", "/tmp/x.sock"])).is_ok());
}

#[test]
fn dbus_is_the_default_and_no_dbus_opts_out() {
    // The bus is served unless explicitly refused: it degrades to
    // notifications on its own, so there is nothing for a user to choose.
    assert!(
        !parse_args_from(args(&["--socket", "/tmp/x.sock"]))
            .unwrap()
            .no_dbus
    );
    assert!(
        parse_args_from(args(&["--no-dbus", "--socket", "/tmp/x.sock"]))
            .unwrap()
            .no_dbus
    );
    // The old `--dbus` spelling is gone, not silently accepted.
    assert!(parse_args_from(args(&["--dbus", "--socket", "/tmp/x.sock"])).is_err());
}

/// `--status` reports *which* plane won, so the attribution has to be the
/// same order `Resolved` applies - a status line that says "settings"
/// where a flag actually won is worse than no status line.
#[test]
fn the_reported_source_follows_the_precedence() {
    assert_eq!(source(true, true), "flag");
    assert_eq!(source(false, true), "settings");
    assert_eq!(source(false, false), "built-in");
}

#[test]
fn the_shortcut_joins_the_custom_keybindings_once() {
    let entry = "/k/myna/";
    for unset in ["", "[]", "@as []"] {
        assert_eq!(custom_keybindings_with(unset, entry), "['/k/myna/']");
    }
    assert_eq!(
        custom_keybindings_with("['/k/custom0/']", entry),
        "['/k/myna/', '/k/custom0/']"
    );
    let bound = "['/k/custom0/', '/k/myna/']";
    assert_eq!(custom_keybindings_with(bound, entry), bound);
}

#[test]
fn dconf_values_are_quoted_strings() {
    assert_eq!(gvariant_string("<Super>t"), "'<Super>t'");
    assert_eq!(
        gvariant_string(r"/opt/it's\myna --toggle"),
        r"'/opt/it\'s\\myna --toggle'"
    );
}

#[test]
fn status_is_a_subcommand_not_a_daemon_flag() {
    // It must parse without --socket/--backend-dir: the state worth
    // reporting includes "no backend configured".
    assert!(parse_args_from(args(&["--status"])).unwrap().status);
    assert!(!parse_args_from(args(&["--toggle"])).unwrap().status);
}

#[test]
fn preedit_is_tri_state() {
    // Unset means "resolve from the persisted mode", which is distinct from
    // an explicit off — `--no-preedit` must survive a streaming tier.
    assert_eq!(
        parse_args_from(args(&["--socket", "/tmp/x.sock"]))
            .unwrap()
            .preedit,
        None
    );
    assert_eq!(
        parse_args_from(args(&["--preedit", "--socket", "/tmp/x.sock"]))
            .unwrap()
            .preedit,
        Some(true)
    );
    assert_eq!(
        parse_args_from(args(&["--no-preedit", "--socket", "/tmp/x.sock"]))
            .unwrap()
            .preedit,
        Some(false)
    );
}

#[test]
fn forced_preedit_overrides_the_mode() {
    // Overrides must not consult settings state at all - that is what
    // makes them usable for debugging on any machine.
    assert!(resolve_preedit(Some(true), myna_core::StreamingMode::Batch));
    assert!(!resolve_preedit(
        Some(false),
        myna_core::StreamingMode::Streaming
    ));
}

#[test]
fn with_no_choice_preedit_follows_the_backend() {
    let a = Args::default();
    assert!(resolved_with(&a, &unset(), Some(true)).preedit);
    assert!(!resolved_with(&a, &unset(), Some(false)).preedit);
    assert!(resolved_with(&a, &unset(), None).preedit);
}

#[test]
fn a_choice_beats_the_backend_and_a_flag_beats_both() {
    let batch = myna_settings::Settings {
        streaming_mode: Some(myna_core::StreamingMode::Batch),
        ..Default::default()
    };
    assert!(!resolved_with(&Args::default(), &batch, Some(true)).preedit);
    let forced = Args {
        preedit: Some(true),
        ..Default::default()
    };
    assert!(resolved_with(&forced, &batch, Some(false)).preedit);
}

#[test]
fn the_preedit_reason_names_what_decided_it() {
    let mode = myna_core::effective_mode(None, Some(false));
    assert_eq!(
        preedit_reason(None, mode),
        "from streaming-mode Batch, the backend's default"
    );
    assert_eq!(preedit_reason(Some(true), mode), "forced true by flag");
}

/// The two inputs arrive from different places; each must resolve against
/// the other's latest value, not reset it.
#[test]
fn the_backend_answer_and_the_choice_resolve_together() {
    let a = Args::default();
    let live = LiveSettings::new(&resolved(&a, &unset()), Live::default());
    assert!(live.preedit.get(), "unknown backend: the schema default");

    live.backend_learned(a.preedit, Some(false));
    assert!(!live.preedit.get());

    let streaming = myna_settings::Settings {
        streaming_mode: Some(myna_core::StreamingMode::Streaming),
        ..Default::default()
    };
    live.settings_changed(&a, &streaming);
    assert!(live.preedit.get(), "the choice wins");

    live.settings_changed(&a, &unset());
    assert!(
        !live.preedit.get(),
        "reset: the backend's answer still stands"
    );

    live.backend_learned(a.preedit, None);
    assert!(live.preedit.get(), "a failed query is unknown again");
}

#[test]
fn a_forced_preedit_ignores_the_backend_answer() {
    let a = Args {
        preedit: Some(false),
        ..Default::default()
    };
    let live = LiveSettings::new(&resolved(&a, &unset()), Live::default());
    live.backend_learned(a.preedit, Some(true));
    assert!(!live.preedit.get());
}

/// A backend that answers `capabilities.query` the way `transport_ws.py`
/// does: greeting first, then one reply. Any other opening frame (a
/// session) is dropped.
fn fake_backend(streaming: Option<bool>) -> (tempdir::Dir, PathBuf) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let dir = tempdir::Dir::new(&format!("caps-{streaming:?}"));
    let path = dir.0.join("backend.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let reply = serde_json::to_string(&myna_core::ServerControl::Capabilities {
        data: myna_core::Capabilities {
            streaming,
            ..Default::default()
        },
    })
    .unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let reply = reply.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await?;
                ws.send(Message::text(r#"{"type": "session.created"}"#))
                    .await?;
                if let Some(Ok(Message::Text(opening))) = ws.next().await
                    && opening.contains("capabilities.query")
                {
                    ws.send(Message::text(reply)).await?;
                }
                Ok::<_, tokio_tungstenite::tungstenite::Error>(())
            });
        }
    });
    (dir, path)
}

mod tempdir {
    pub(super) struct Dir(pub std::path::PathBuf);
    impl Dir {
        pub(super) fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "myna-desktop-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }
}

#[tokio::test]
async fn a_press_asks_the_backend_whether_it_streams() {
    for streaming in [Some(true), Some(false), None] {
        let (_dir, path) = fake_backend(streaming);
        assert_eq!(backend_streams(&path).await, streaming);
    }
}

/// The wiring: a press's session asks the backend it resolved, and the
/// answer reaches the cell the controller reads, whatever the session
/// itself then does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_session_learns_the_backend_mode() {
    let (_dir, path) = fake_backend(Some(false));
    let backend = BackendSocket::Fixed(path);
    let args = Args {
        backend: Some(backend.clone()),
        ..Default::default()
    };
    let live = LiveSettings::new(&resolved(&args, &unset()), Live::default());
    assert!(live.preedit.get());
    let mut factory = make_session(
        backend,
        &args,
        &live,
        Readiness::new(),
        None,
        Arc::default(),
        None,
        None,
    );
    let (events_tx, _events_rx) = mpsc::channel(16);
    let session = factory(events_tx);
    session.stop.stop();
    drop(tokio::time::timeout(Duration::from_secs(5), session.run).await);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while live.preedit.get() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!live.preedit.get(), "the batch backend's answer landed");
}

/// Several models may be connected: a graph naming none runs on Myna's,
/// as the settings hold it at the session's start; one naming its own
/// keeps it.
#[test]
fn a_graph_naming_no_model_follows_myna_s_model_live() {
    let args = Args::default();
    let live = LiveSettings::new(&resolved(&args, &unset()), Live::default());
    let mut own = myna_graphs::graphs::Graph::new("files", "Files", Vec::new());
    own.model.provider = Some("myna-whisper".into());
    let plain = myna_graphs::graphs::Graph::new("d", "D", Vec::new());
    assert_eq!(live.model_for(Some(&plain)), None);
    let settings = myna_settings::Settings {
        speech_model: Some("myna-parakeet".into()),
        ..unset()
    };
    live.settings_changed(&args, &settings);
    assert_eq!(
        live.model_for(Some(&plain)).as_deref(),
        Some("myna-parakeet")
    );
    assert_eq!(live.model_for(None).as_deref(), Some("myna-parakeet"));
    assert_eq!(live.model_for(Some(&own)).as_deref(), Some("myna-whisper"));
}

#[tokio::test]
async fn an_unreachable_backend_streams_unknown() {
    let dir = tempdir::Dir::new("caps-missing");
    assert_eq!(backend_streams(&dir.0.join("absent.sock")).await, None);
}

// Regression (manual test report, 2026-07-31): the HUD pill visibly
// "blinked" on (re)start — recording→loading→recording published in
// quick succession because `readiness.reset()` used to run lazily inside
// the session's `async move` block, only once that future was first
// polled. The controller publishes `IndicatorState::Recording`
// *synchronously* right after `session.start()` returns (before the
// future is ever polled), so a `ready_seen` left `true` from the
// *previous* utterance made that first publish read `"recording"`
// instead of the correct cold-start `"loading"`.
//
// `make_session`'s returned factory must reset `readiness` synchronously,
// the moment it's called — provably before the returned `run` future is
// ever polled/awaited.
//
// A press with no model to resolve resets it too: a stale `ready_seen`
// there played the Start cue ahead of the error.
#[test]
fn make_session_resets_readiness_synchronously_before_run_is_polled() {
    for backend in [
        BackendSocket::Fixed(PathBuf::from("/tmp/myna-desktop-test-unused.sock")),
        BackendSocket::Search(PathBuf::from("/nonexistent/share").into()),
    ] {
        resets_readiness_before_run_is_polled(backend);
    }
}

fn resets_readiness_before_run_is_polled(backend: BackendSocket) {
    let args = Args {
        backend: Some(backend.clone()),
        ..Default::default()
    };
    let readiness = Readiness::new();
    // Simulate a previous utterance that reached Ready — the exact stale
    // state that triggered the flicker.
    readiness.note_ready();
    assert!(
        readiness.ready_seen(),
        "test setup: readiness should start warm"
    );

    let resolved = Resolved::new(&args, &myna_settings::Settings::default(), None);
    let mut factory = make_session(
        backend,
        &args,
        &LiveSettings::new(&resolved, Live::default()),
        readiness.clone(),
        None,
        Arc::default(),
        None,
        None,
    );
    let (events_tx, _events_rx) = mpsc::channel(1);
    // Calling the factory is synchronous; `run` below is deliberately
    // never polled/awaited, proving the reset can't be hiding inside it.
    let _session = factory(events_tx);

    assert!(
        !readiness.ready_seen(),
        "readiness must already be reset by the time session.start() \
         returns, before the controller's next set_state(Recording) \
         call — not lazily inside the unpolled session future"
    );
}

#[test]
fn control_toggle_hint_asks_whether_the_daemon_is_running() {
    let hint = toggle_hint_for(Activation::Control).join(" ");
    assert!(hint.contains("--socket"), "{hint}");
}

/// With Settings closed, even five minutes must not open a model socket.
#[tokio::test(start_paused = true)]
async fn engines_leave_idle_backends_alone() {
    let dir = tempdir::Dir(tmpdir("idle-engines"));
    let provider = dir.0.join("provider");
    std::fs::create_dir_all(&provider).unwrap();
    std::fs::write(
        provider.join("provider.env"),
        "SNAP_NAME=myna-whisper\nUNIX_SOCKET=myna.sock\n",
    )
    .unwrap();
    let listener = tokio::net::UnixListener::bind(provider.join("myna.sock")).unwrap();
    let bus = myna_desktop::dbus::FakeBus::new();
    let service = DictationService::new(bus.clone());
    let requests = Arc::new(tokio::sync::Notify::new());
    let worker = tokio::spawn(daemon::publish_engines(
        service.bus(),
        BackendSocket::Search(dir.0.clone().into()),
        Arc::clone(&requests),
    ));
    tokio::task::yield_now().await;
    for _ in 0..20 {
        tokio::time::advance(Duration::from_secs(15)).await;
        tokio::task::yield_now().await;
    }
    assert!(
        !worker.is_finished(),
        "publisher must remain ready for Settings"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(1), listener.accept())
            .await
            .is_err(),
        "idle daemon opened a backend connection"
    );
    assert_eq!(bus.property("ModelEngines"), None);
    tokio::time::resume();
    let server = tokio::spawn(async move {
        use futures_util::{SinkExt, StreamExt};
        use serde_json::{Value, json};
        use tokio_tungstenite::tungstenite::Message;
        for free in [100, 200] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            ws.send(Message::text(json!({"type":"session.created"}).to_string()))
                .await
                .unwrap();
            let Message::Text(query) = ws.next().await.unwrap().unwrap() else {
                panic!("query");
            };
            assert_eq!(
                serde_json::from_str::<Value>(&query).unwrap()["type"],
                "capabilities.query"
            );
            ws.send(Message::text(
                json!({
                    "type": "capabilities", "data": {
                        "models": ["b@gpu", "b@cpu"], "memory_free": {"ram": free}
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();
        }
        listener
    });
    // Opening Settings, then focusing it again, must read changed memory.
    for free in [100, 200] {
        requests.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(PropertyValue::Str(json)) = bus.property("ModelEngines") {
                    let engines =
                        serde_json::from_str::<Vec<myna_graphs::engines::ModelEngines>>(&json)
                            .unwrap();
                    if engines[0].free["ram"] == free {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    let listener = server.await.unwrap();
    tokio::time::pause();
    for _ in 0..20 {
        tokio::time::advance(Duration::from_secs(15)).await;
        tokio::task::yield_now().await;
    }
    assert!(!worker.is_finished());
    assert!(
        tokio::time::timeout(Duration::from_millis(1), listener.accept())
            .await
            .is_err()
    );
    worker.abort();
}

#[test]
fn the_portal_toggle_hint_asks_whether_the_daemon_is_running() {
    let hint = toggle_hint_for(Activation::Portal).join(" ");
    assert!(hint.contains("--socket"), "{hint}");
}

#[tokio::test]
async fn activation_is_published_to_the_bus() {
    let fake = myna_desktop::dbus::FakeBus::new();
    let bus: SharedBus = Arc::new(tokio::sync::Mutex::new(fake.clone()));
    publish_activation(Some(&bus), "portal").await;
    assert_eq!(
        fake.property("Activation"),
        Some(PropertyValue::Str("portal".into()))
    );
}

/// Toggle never asks for the portal binding: setup is explicit.
#[test]
fn a_toggle_never_asks_for_the_portal_binding() {
    let handles = Handles::new(&resolved(&Args::default(), &unset()));
    handles.trigger.poke().poke();
    assert_eq!(handles.binding.phase(), Phase::Idle);
    assert_eq!(handles.binding.status(), ShortcutStatus::Unbound);
}

/// Both external ways out (SIGTERM/SIGINT and a lost session bus) must
/// stop the portal task so a pending dialog is closed before exit.
#[tokio::test]
async fn external_exit_stops_the_portal_task() {
    for bus_loss in [false, true] {
        let binding = Binding::new();
        let portal = PortalTask {
            binding: binding.clone(),
            handle: tokio::spawn(async {}),
        };
        let ready = || futures_util::future::ready(()).boxed();
        let pending = || futures_util::future::pending().boxed();
        let (bus_lost, shutdown) = if bus_loss {
            (ready(), pending())
        } else {
            (pending(), ready())
        };
        let exit = daemon::finish_controller(
            futures_util::future::pending::<RunEnd>(),
            &tokio::sync::Notify::new(),
            bus_lost,
            shutdown,
            Some(portal),
        )
        .await;
        assert!(matches!(
            (bus_loss, exit),
            (true, ControllerExit::BusLost) | (false, ControllerExit::Terminated)
        ));
        assert_eq!(
            binding.phase(),
            Phase::Shutdown,
            "bus_loss={bus_loss} did not stop the portal task"
        );
    }
}

async fn wait_for_toggle(path: &std::path::Path) {
    for _ in 0..200 {
        if send_toggle(path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the control socket never came up at {}", path.display());
}

#[tokio::test]
async fn both_activation_paths_keep_the_control_socket() {
    let dir = tempdir::Dir(tmpdir("activation-paths"));
    let fake = myna_desktop::dbus::FakeBus::new();
    let bus: SharedBus = Arc::new(tokio::sync::Mutex::new(fake.clone()));
    let press = Some(myna_desktop::shortcut::TriggerEdge::Press);

    let mut args = Args {
        control: Some(dir.0.join("portal.sock")),
        ..Default::default()
    };
    let mut trigger = ControlTrigger::new();
    let portal = portal_activation(
        &args,
        Some(&bus),
        &trigger,
        Binding::new(),
        Autostart::new(),
    )
    .await;
    assert_eq!(
        fake.property("Activation"),
        Some(PropertyValue::Str("control".into()))
    );
    wait_for_toggle(&control_path(&args)).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), trigger.next_edge()).await,
        Ok(press)
    );
    assert!(
        matches!(fake.property("Setup"), Some(PropertyValue::Str(json)) if json.contains("shortcut")),
        "{:?}",
        fake.property("Setup")
    );
    assert_eq!(
        portal.binding.phase(),
        Phase::Idle,
        "neither startup nor a press may ask the portal to bind"
    );
    let binding = portal.binding.clone();
    portal.stop().await;
    assert_eq!(binding.phase(), Phase::Shutdown);

    args.control = Some(dir.0.join("control.sock"));
    let mut trigger = ControlTrigger::new();
    control_activation(&args, None, &trigger).await;
    wait_for_toggle(&control_path(&args)).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), trigger.next_edge()).await,
        Ok(press)
    );
}

#[tokio::test]
async fn setup_says_when_the_desktop_cannot_start_the_app_at_login() {
    let dir = tempdir::Dir(tmpdir("autostart-unavailable"));
    let fake = myna_desktop::dbus::FakeBus::new();
    let bus: SharedBus = Arc::new(tokio::sync::Mutex::new(fake.clone()));
    let args = Args {
        control: Some(dir.0.join("portal.sock")),
        ..Default::default()
    };
    let trigger = ControlTrigger::new();
    let autostart = Autostart::new();
    let portal = portal_activation(
        &args,
        Some(&bus),
        &trigger,
        Binding::new(),
        autostart.clone(),
    )
    .await;
    let says_unavailable = || {
        matches!(fake.property("Setup"),
            Some(PropertyValue::Str(json)) if json.contains(r#""autostart":"unavailable""#))
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!says_unavailable(), "{:?}", fake.property("Setup"));
    autostart.set_unavailable(true);
    for _ in 0..50 {
        if says_unavailable() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(says_unavailable(), "{:?}", fake.property("Setup"));
    portal.stop().await;
}

#[test]
fn stopping_the_runtime_does_not_wait_for_stuck_blocking_work() {
    let rt = daemon_runtime().unwrap();
    rt.spawn_blocking(|| std::thread::sleep(Duration::from_secs(30)));
    std::thread::sleep(Duration::from_millis(100));
    let began = std::time::Instant::now();
    stop_runtime(rt);
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "{:?}",
        began.elapsed()
    );
}
