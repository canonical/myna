use myna_graphs::features::{Features, SpeechFeatures};
use myna_platform::components::{Blocker, ComponentStatus, Purpose};

use super::redact::{scrub_home, scrub_user};
use super::*;
use crate::adapters::snap::installed::InstalledSnap;
use crate::machine::{AudioDrops, InputLevels, LastError};
use crate::onboarding::ExtensionCopy;
use crate::runtime::{ComponentBuild, RuntimeKind};

/// The channel this build installs from, which the fixtures follow.
const ON: &str = "latest/edge/main";

/// The value of the field labelled `label`, or `None` when the report
/// has no such line.
fn field_value<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix(label)
            .filter(|rest| rest.starts_with(' '))
            .map(str::trim_start)
    })
}

/// A wrapped value continues under its own column, not at the margin.
#[test]
fn continuations_align_to_the_value_or_the_indent() {
    let report = present_diagnostics(DiagnosticInput {
        extension: Some(ExtensionReport::NotInstalled),
        ..running_daemon(None)
    });
    let text = report.copy_text();
    let columns = report.continuation_columns();
    assert_eq!(text.lines().count(), columns.len());
    for (line, &column) in text.lines().zip(columns) {
        if field_value(line, "Last error").is_some() {
            assert_eq!(
                line.len() - field_value(line, "Last error").unwrap().len(),
                column
            );
        } else if line.starts_with("  ") && !line.starts_with("    ") {
            assert_eq!(column, 2, "{line:?}");
        } else if !line.starts_with(' ') {
            assert_eq!(column, 0, "{line:?}");
        }
    }
}

/// Labels of every length line their values up in one column, so a long
/// label never runs into its value.
#[test]
fn field_values_share_one_column() {
    let text = present_diagnostics(DiagnosticInput {
        extension: Some(ExtensionReport::NotInstalled),
        ..running_daemon(None)
    })
    .copy_text();
    let columns: Vec<usize> = ["Version", "Last error", "Shell extension"]
        .iter()
        .map(|label| {
            let line = text
                .lines()
                .find(|line| line.trim_start().starts_with(label))
                .unwrap_or_else(|| panic!("no {label} line in {text}"));
            line.len() - field_value(line, label).expect("value").len()
        })
        .collect();
    assert!(columns.windows(2).all(|w| w[0] == w[1]), "{text}");
    assert!(text.contains("Shell extension not installed"), "{text}");
    assert!(text.contains("Last error      none"), "{text}");
}

/// The path is the diagnosis: a permission denied on sysfs means a plug
/// is not connected.
#[test]
fn system_paths_are_kept_and_the_home_becomes_a_tilde() {
    let scrub = |value| scrub_home(value, "/home/alice/");
    assert_eq!(
        scrub("open /sys/bus/usb/devices: permission denied"),
        "open /sys/bus/usb/devices: permission denied"
    );
    assert_eq!(
        scrub("failed at /home/alice/Private Recording.wav"),
        "failed at ~/Private Recording.wav"
    );
    assert_eq!(scrub("cd /home/alice"), "cd ~");
    assert_eq!(
        scrub("/media/alice/usb, /home/alicex, /srv/home/alice/x"),
        "/media/alice/usb, /home/alicex, /srv/home/alice/x"
    );
    assert_eq!(scrub("échec sans chemin"), "échec sans chemin");
}

#[test]
fn a_root_home_changes_nothing() {
    assert_eq!(scrub_home("/etc/hosts", "/"), "/etc/hosts");
}

#[test]
fn sanitize_scrubs_secrets_and_keeps_system_paths() {
    let text = redact_text("failed at /run/myna.sock --token=abc123 rest");
    assert_eq!(text, "failed at /run/myna.sock --token=[redacted] rest");
}

#[test]
fn an_error_that_mentions_dictation_or_audio_is_kept() {
    for error in [
        "dictation failed: x",
        "audio device busy",
        "text: input rejected",
        "prompt too long",
    ] {
        assert_eq!(redact_text(error), error);
    }
}

#[test]
fn a_secret_assignment_is_still_scrubbed() {
    assert_eq!(
        redact_text("dictation failed: token=abc123 password=hunter2 rest"),
        "dictation failed: token=[redacted] password=[redacted] rest"
    );
}

fn form_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(hex, 16).unwrap());
                i += 2;
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8(out).unwrap()
}

fn prefilled(url: &str) -> String {
    let (form, field) = url
        .split_once("&diagnostics=")
        .expect("a diagnostics field");
    assert_eq!(
        form,
        "https://github.com/canonical/myna/issues/new?template=report.yml"
    );
    form_decode(field)
}

#[test]
fn the_issue_carries_the_report_verbatim() {
    let report = "Myna Settings 1.0\n    CPU   x86 & co, 100% 粵語 a+b=c?#\n";
    let url = issue_url(report).expect("a short report fits");
    assert!(!url.contains(' ') && !url.contains('#'), "{url}");
    assert_eq!(prefilled(&url), report);
}

/// GitHub refuses an oversized URL outright; the report then goes
/// through the clipboard whole rather than losing its tail.
#[test]
fn an_oversized_report_is_not_put_in_the_url() {
    let report = (0..2_000).fold(String::new(), |mut out, n| {
        writeln!(out, "line {n}").unwrap();
        out
    });
    assert_eq!(issue_url(&report), None);
}

#[test]
fn the_paste_form_asks_for_the_clipboard() {
    let url = issue_paste_url();
    assert!(url.len() <= ISSUE_URL_BUDGET);
    assert_eq!(
        prefilled(&url),
        "Paste the diagnostics report from your clipboard here."
    );
}

#[test]
fn the_system_leads_the_report() {
    let report = present_diagnostics(DiagnosticInput {
        inventory_complete: true,
        system: Some(SystemFacts {
            os: "Ubuntu 26.04 LTS".into(),
            kernel: "7.3.0-6-generic".into(),
            desktop: "ubuntu:GNOME, wayland".into(),
            shell: Some("49.0".into()),
            languages: vec!["de_DE".into(), "de".into()],
        }),
        ..DiagnosticInput::default()
    });
    let text = report.copy_text();
    assert_eq!(
        field_value(&text, "OS"),
        Some("Ubuntu 26.04 LTS, kernel 7.3.0-6-generic")
    );
    assert_eq!(
        field_value(&text, "Desktop"),
        Some("ubuntu:GNOME, wayland, GNOME Shell 49.0")
    );
    assert_eq!(field_value(&text, "Languages"), Some("de_DE, de"));
    assert!(text.find("System:").unwrap() < text.find("Machine:").unwrap());
}

#[test]
fn empty_state_still_reports_versions_and_onboarding_state() {
    let report = present_diagnostics(DiagnosticInput {
        inventory_complete: true,
        ..DiagnosticInput::default()
    });
    let text = report.copy_text();
    assert!(text.contains("Myna Settings "));
    assert!(text.contains("Onboarding: Dictation is not installed"));
    assert!(!text.contains("snap install"));
    assert!(text.contains("Models:\n  (none discovered)"));
    assert!(text.contains("Problems:\n  (none)"));
}

/// Installed is not usable: with every model disconnected, dictation
/// fails, so the report must not read Ready with no problems.
#[test]
fn a_disconnected_model_is_not_ready() {
    let input = |connection| DiagnosticInput {
        inventory_complete: true,
        installed: built(vec![InstalledSnap {
            name: "myna".into(),
            version: "0.1.0".into(),
            ..InstalledSnap::default()
        }]),
        backends: vec![BackendDiagnostic {
            provider: "myna-parakeet".into(),
            connection,
            ..BackendDiagnostic::default()
        }],
        ..DiagnosticInput::default()
    };
    let report = present_diagnostics(input(DiagnosticConnection::NotConnected));
    assert_eq!(report.onboarding(), OnboardingState::NoModelConnected);
    let text = report.copy_text();
    assert!(text.contains("Onboarding: No model connected"), "{text}");
    assert!(
        text.contains("Problems:\n  No model is connected. Choose one to use for dictation."),
        "{text}"
    );

    let report = present_diagnostics(input(DiagnosticConnection::Connected));
    assert_eq!(report.onboarding(), OnboardingState::Ready);
    assert!(report.copy_text().contains("Problems:\n  (none)"));
}

#[test]
fn a_problem_is_one_sentence_and_blocks_the_ready_state() {
    let report = present_diagnostics(DiagnosticInput {
        problems: vec!["Installed snaps: permission denied".into()],
        ..DiagnosticInput::default()
    });
    let text = report.copy_text();
    assert!(text.contains("Problems:\n  Installed snaps: permission denied"));
    assert_eq!(report.onboarding(), OnboardingState::Unavailable);
}

#[test]
fn a_missing_input_method_is_a_problem_and_not_ready() {
    use crate::diagnostics::ComponentFact;
    let input = |status| DiagnosticInput {
        inventory_complete: true,
        installed: built(vec![InstalledSnap {
            name: "myna".into(),
            version: "0.1.0".into(),
            ..InstalledSnap::default()
        }]),
        backends: vec![BackendDiagnostic {
            provider: "myna-parakeet".into(),
            connection: DiagnosticConnection::Connected,
            ..BackendDiagnostic::default()
        }],
        desktop: vec![ComponentFact {
            purpose: Purpose::TextInput,
            status,
        }],
        ..DiagnosticInput::default()
    };
    let report = present_diagnostics(input(ComponentStatus::Unavailable));
    assert_eq!(report.onboarding(), OnboardingState::NoInputMethod);
    let text = report.copy_text();
    assert!(
        text.contains("Onboarding: No input method set up"),
        "{text}"
    );
    assert!(
        text.contains("Problems:\n  IBus is not installed"),
        "{text}"
    );
    for (status, problem) in [
        (ComponentStatus::Inactive, "The input method is not set up"),
        (
            ComponentStatus::NeedsRelogin,
            "The input method is not set up",
        ),
        (
            ComponentStatus::Blocked(Blocker::Incompatible),
            "Another input method is in use",
        ),
    ] {
        let report = present_diagnostics(input(status));
        assert_eq!(report.onboarding(), OnboardingState::NoInputMethod);
        let text = report.copy_text();
        assert!(text.contains(&format!("Problems:\n  {problem}")), "{text}");
    }
    let report = present_diagnostics(input(ComponentStatus::Failed));
    assert_eq!(report.onboarding(), OnboardingState::Ready);
    let report = present_diagnostics(input(ComponentStatus::Active));
    assert_eq!(report.onboarding(), OnboardingState::Ready);
    assert!(report.copy_text().contains("Problems:\n  (none)"));
}

#[test]
fn an_xfce_session_reports_its_input_method_and_indicator_host() {
    use crate::diagnostics::ComponentFact;
    let report = present_diagnostics(DiagnosticInput {
        desktop: vec![
            ComponentFact {
                purpose: Purpose::TextInput,
                status: ComponentStatus::Unavailable,
            },
            ComponentFact {
                purpose: Purpose::StatusSurface,
                status: ComponentStatus::Active,
            },
        ],
        ..DiagnosticInput::default()
    });
    let text = report.copy_text();
    assert_eq!(field_value(&text, "Input method"), Some("not installed"));
    assert_eq!(field_value(&text, "Indicator host"), Some("active"));
    assert_eq!(field_value(&text, "Shell extension"), None);
}

#[test]
fn the_report_names_the_machine_and_what_each_process_costs() {
    let report = present_diagnostics(DiagnosticInput {
        inventory_complete: true,
        system: None,
        runtime: Some(RuntimeKind::Snap),
        update_channel: Some(ON.into()),
        version_skew: true,
        installed: built(vec![InstalledSnap {
            name: "myna".into(),
            version: "0.1.0".into(),
            ..InstalledSnap::default()
        }]),
        machine: Some(MachineFacts {
            cpu: "amd64 AuthenticAMD, avx2".into(),
            memory: "30.1 GiB RAM, 8.0 GiB swap".into(),
            gpus: vec!["AMD 0x1114 gfx1152 512.0 MiB VRAM".into()],
        }),
        daemon: Some(ProcessMemory {
            pid: 42,
            resident: 16 * 1024 * 1024,
            peak: 18 * 1024 * 1024,
        }),
        daemon_report: Some(DaemonReport {
            drops: Some(AudioDrops { not_active: 3 }),
            input: Some(InputReport::Levels(InputLevels {
                offset_db: -82,
                floor_db: -61,
                speech_db: Some(-27),
                snr_db: Some(31),
            })),
            last_error: None,
            backend_warning: None,
            features: None,
            autostart_unavailable: false,
        }),
        extension: Some(ExtensionReport::Known {
            state: "active".into(),
            copy: ExtensionCopy::MynaConfigPackage,
            version: None,
            superseded: false,
            error: None,
        }),
        desktop: Vec::new(),
        performance: None,
        backends: vec![BackendDiagnostic {
            provider: "myna-parakeet".into(),
            build: ComponentBuild {
                version: "0.1.0".into(),
                ..ComponentBuild::default()
            },
            connection: DiagnosticConnection::Connected,
            used_for_dictation: false,
            engine: Some("cpu".into()),
            model: Some("parakeet-tdt-0.6b-v3".into()),
            services: vec!["server: Active".into()],
            memory: Some(ProcessMemory {
                pid: 43,
                resident: 20 * 1024 * 1024,
                peak: 1500 * 1024 * 1024,
            }),
            problems: Vec::new(),
        }],
        problems: Vec::new(),
        uses: Uses::default(),
        feeding: None,
    });
    let text = report.copy_text();

    assert!(text.contains("avx2"), "{text}");
    assert!(text.contains("gfx1152"), "{text}");
    // The peak is the point: idle residency says nothing about whether
    // this machine can hold the model.
    assert!(
        text.contains("20.0 MiB now, 1.5 GiB peak (pid 43)"),
        "{text}"
    );
    assert!(text.contains("parakeet-tdt-0.6b-v3"), "{text}");
    assert!(text.contains("3 chunks dropped this session"), "{text}");
    assert_eq!(
        field_value(&text, "Input"),
        Some("offset -82 dBFS, floor -61 dBFS, speech -27 dBFS, SNR 31 dB"),
        "{text}"
    );
    assert!(report.warnings().is_empty(), "{:?}", report.warnings());
    assert_eq!(field_value(&text, "Last error"), Some("none"), "{text}");
    assert_eq!(
        field_value(&text, "Shell extension"),
        Some("active, myna-config package"),
        "{text}"
    );
    assert!(text.contains("Problems:\n  (none)"), "{text}");
    // Nothing in the report came from outside this crate but the
    // channel it was built to install from.
    assert!(!text.replace(ON, "").contains('/'), "{text}");
}

fn running_daemon(last_error: Option<LastError>) -> DiagnosticInput {
    DiagnosticInput {
        runtime: Some(RuntimeKind::Snap),
        update_channel: Some(ON.into()),
        version_skew: true,
        installed: built(vec![InstalledSnap {
            name: "myna".into(),
            version: "0.1.0".into(),
            ..InstalledSnap::default()
        }]),
        daemon: Some(ProcessMemory {
            pid: 42,
            resident: 1024,
            peak: 1024,
        }),
        daemon_report: Some(DaemonReport {
            drops: None,
            input: None,
            last_error,
            backend_warning: None,
            features: None,
            autostart_unavailable: false,
        }),
        ..DiagnosticInput::default()
    }
}

/// A daemon in its own Flatpak sandbox is not in Settings' /proc, but it
/// answers on the bus: Diagnostics must not call it "not running".
#[test]
fn a_daemon_that_answers_but_is_not_in_proc_is_not_called_not_running() {
    let mut daemon = running_daemon(None);
    daemon.daemon = None;
    let text = present_diagnostics(daemon.clone()).copy_text();
    assert!(!text.contains("not running"), "{text}");
    assert!(text.contains("Last error"), "{text}");
    daemon.daemon_report = None;
    let text = present_diagnostics(daemon).copy_text();
    assert_eq!(field_value(&text, "Process"), Some("not running"), "{text}");
}

/// The daemon found no Background portal backend (Xfce without
/// xdg-desktop-portal-xapp): Settings says Myna will not start at login and
/// what installs the fix, and says nothing when the daemon does not report it.
#[test]
fn a_desktop_that_cannot_autostart_says_how_to_fix_it() {
    let mut daemon = running_daemon(None);
    assert!(
        !present_diagnostics(daemon.clone())
            .copy_text()
            .contains("xdg-desktop-portal-xapp")
    );
    daemon.daemon_report.as_mut().unwrap().autostart_unavailable = true;
    let report = present_diagnostics(daemon);
    assert_eq!(
        report
            .warnings()
            .iter()
            .filter(|warning| warning.remedy.contains("xdg-desktop-portal-xapp"))
            .count(),
        1
    );
    assert!(
        report
            .copy_text()
            .contains("Myna will not start when you log in"),
        "{}",
        report.copy_text()
    );
}

/// The notice that said so is shown once and gone; the page keeps saying
/// it for as long as the model serves that way.
#[test]
fn a_model_serving_worse_than_configured_is_a_problem() {
    let mut daemon = running_daemon(None);
    daemon.daemon_report.as_mut().unwrap().backend_warning =
        Some("Using the CPU: GPU unavailable".into());
    let text = present_diagnostics(daemon).copy_text();
    assert!(
        text.contains("Problems:\n  Using the CPU: GPU unavailable\n"),
        "{text}"
    );
}

fn with_input(input: InputReport) -> DiagnosticReport {
    let mut daemon = running_daemon(None);
    daemon.daemon_report.as_mut().unwrap().input = Some(input);
    present_diagnostics(daemon)
}

#[test]
fn an_offset_microphone_is_a_warning() {
    let levels = |offset_db| {
        InputReport::Levels(InputLevels {
            offset_db,
            floor_db: -60,
            speech_db: None,
            snr_db: None,
        })
    };
    let report = with_input(levels(-13));
    assert_eq!(
        field_value(&report.copy_text(), "Input"),
        Some("offset -13 dBFS, floor -60 dBFS, no speech heard")
    );
    assert_eq!(report.warnings().len(), 1);
    assert!(
        report.warnings()[0].cause.contains("(-13 dBFS)"),
        "{:?}",
        report.warnings()
    );
    assert_eq!(with_input(levels(-40)).warnings().len(), 1);
    assert_eq!(with_input(levels(-41)).warnings(), []);
}

#[test]
fn a_noisy_last_dictation_is_a_warning() {
    let levels = |snr_db| {
        InputReport::Levels(InputLevels {
            offset_db: -90,
            floor_db: -40,
            speech_db: Some(-3),
            snr_db,
        })
    };
    let report = with_input(levels(Some(6)));
    assert_eq!(
        field_value(&report.copy_text(), "Input"),
        Some("offset -90 dBFS, floor -40 dBFS, speech -3 dBFS, SNR 6 dB")
    );
    assert_eq!(report.warnings().len(), 1);
    assert!(
        report.warnings()[0].cause.contains("(SNR 6 dB)"),
        "{:?}",
        report.warnings()
    );
    assert_eq!(with_input(levels(Some(9))).warnings().len(), 1);
    assert_eq!(with_input(levels(Some(10))).warnings(), []);
    // A loud floor under loud speech, an AGC headset's, is not noise.
    assert_eq!(with_input(levels(Some(37))).warnings(), []);
    assert_eq!(with_input(levels(None)).warnings(), []);
}

#[test]
fn before_any_dictation_the_input_says_so() {
    let report = with_input(InputReport::NotYet);
    assert_eq!(
        field_value(&report.copy_text(), "Input"),
        Some("no dictation yet")
    );
    assert_eq!(report.warnings(), []);
    // An older daemon publishes nothing, and the line is left out.
    let text = present_diagnostics(running_daemon(None)).copy_text();
    assert_eq!(field_value(&text, "Input"), None, "{text}");
}

/// The page and the exported report are the same text, and the detail is
/// the one value in it that came from outside: it is shown whole.
#[test]
fn the_last_error_is_shown_with_its_detail() {
    let report = present_diagnostics(running_daemon(Some(LastError {
        headline: "Model not connected".into(),
        detail: "/nonexistent/share: no model snap is connected; \
                 cannot reach the model: /run/user/1000/snap.myna/backend/provider/myna.sock"
            .into(),
        at: "2026-10-01 09:30:00".into(),
    })));
    let text = report.copy_text();
    assert_eq!(
        field_value(&text, "Last error"),
        Some(
            "Model not connected (/nonexistent/share: no model snap is connected; cannot reach the model: /run/user/1000/snap.myna/backend/provider/myna.sock), 2026-10-01 09:30:00"
        ),
        "{text}"
    );
}

#[test]
fn the_running_extension_is_named_with_its_version() {
    let report = present_diagnostics(DiagnosticInput {
        extension: Some(ExtensionReport::Known {
            state: "active".into(),
            copy: ExtensionCopy::UbuntuPackage,
            version: Some("1".into()),
            superseded: true,
            error: None,
        }),
        ..running_daemon(None)
    });
    let text = report.copy_text();
    assert_eq!(
        field_value(&text, "Shell extension"),
        Some("active, Ubuntu package, version 1, replaced at the next login"),
        "{text}"
    );
}

#[test]
fn a_failed_extension_shows_gnome_shells_error_without_the_home() {
    let report = present_diagnostics(DiagnosticInput {
        extension: Some(ExtensionReport::Known {
            state: "error".into(),
            copy: ExtensionCopy::UserCopy,
            version: None,
            superseded: false,
            error: Some(format!(
                "SyntaxError at {}/x/extension.js: bad",
                gio::glib::home_dir().display()
            )),
        }),
        ..running_daemon(None)
    });
    let text = report.copy_text();
    assert_eq!(
        field_value(&text, "Shell extension"),
        Some("error, user copy (SyntaxError at ~/x/extension.js: bad)"),
        "{text}"
    );
    for (extension, line) in [
        (ExtensionReport::NoShell, "gnome-shell did not answer"),
        (ExtensionReport::NotInstalled, "not installed"),
        (
            ExtensionReport::SinceLogin {
                at_next_login: true,
            },
            "installed since login, starts at the next one",
        ),
        (
            ExtensionReport::SinceLogin {
                at_next_login: false,
            },
            "installed since login, not enabled",
        ),
    ] {
        let text = present_diagnostics(DiagnosticInput {
            extension: Some(extension),
            ..running_daemon(None)
        })
        .copy_text();
        assert_eq!(field_value(&text, "Shell extension"), Some(line), "{text}");
    }
}

/// An older daemon publishes no last error; that reads as "none", never
/// as a problem.
#[test]
fn no_last_error_reads_as_none() {
    let report = present_diagnostics(running_daemon(None));
    assert_eq!(field_value(&report.copy_text(), "Last error"), Some("none"));
    let report = present_diagnostics(DiagnosticInput {
        daemon_report: None,
        ..running_daemon(None)
    });
    assert_eq!(field_value(&report.copy_text(), "Last error"), Some("none"));
    assert!(report.copy_text().contains("Problems:\n  (none)"));
}

fn built(
    providers: impl IntoIterator<Item = InstalledSnap>,
) -> Vec<crate::runtime::ComponentBuild> {
    providers
        .into_iter()
        .map(|provider| (&provider).into())
        .collect()
}

fn provider(name: &str, version: &str, revision: &str, channel: &str) -> InstalledSnap {
    InstalledSnap {
        name: name.into(),
        version: version.into(),
        revision: revision.into(),
        channel: channel.into(),
    }
}

fn parakeet(features: Option<SpeechFeatures>) -> DiagnosticInput {
    let mut input = running_daemon(None);
    input.installed = built(vec![
        provider("myna", "0.3.4", "120", ON),
        provider("myna-parakeet", "0.3.2", "30", ON),
    ]);
    input.backends = vec![BackendDiagnostic {
        provider: "myna-parakeet".into(),
        build: (&provider("myna-parakeet", "0.3.2", "30", ON)).into(),
        connection: DiagnosticConnection::Connected,
        used_for_dictation: true,
        engine: Some("cpu".into()),
        ..BackendDiagnostic::default()
    }];
    input.daemon_report.as_mut().unwrap().features = Some(Features {
        speech: features.into_iter().collect(),
        diarization: true,
        default_speech: None,
    });
    input
}

fn says(timestamps: Option<bool>, keywords: bool) -> SpeechFeatures {
    SpeechFeatures {
        provider: "myna-parakeet".into(),
        answered: true,
        version: Some("0.3.2".into()),
        timestamps,
        keywords,
        ..SpeechFeatures::default()
    }
}

fn labelling(input: DiagnosticInput) -> DiagnosticInput {
    DiagnosticInput {
        uses: Uses {
            vocabulary: false,
            setups: vec![SetupUse {
                model: None,
                dictation: false,
                speaker_labels: true,
            }],
        },
        ..input
    }
}

/// Every component names its build: version, revision and channel.
#[test]
fn components_name_version_revision_and_channel() {
    let mut input = parakeet(Some(says(Some(true), true)));
    input
        .installed
        .push((&provider("myna-text", "0.3.3", "7", ON)).into());
    input
        .installed
        .push((&provider("myna-diarization", "0.1", "x2", "")).into());
    let text = present_diagnostics(input).copy_text();
    assert_eq!(
        field_value(&text, "Version"),
        Some(format!("0.3.4 (rev 120, {ON})").as_str()),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  myna-parakeet 0.3.2 (rev 30, {ON}) - Connected, used for dictation\n"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("  myna-text 0.3.3 (rev 7, {ON})\n")),
        "{text}"
    );
    assert!(text.contains("  myna-diarization 0.1 (rev x2)\n"), "{text}");
    assert_eq!(
        field_value(&text, "Features"),
        Some("word timings yes, vocabulary yes"),
        "{text}"
    );
    assert_eq!(
        field_value(&text, "Speaker identification"),
        Some("connected"),
        "{text}"
    );
}

/// A model refreshed but not restarted serves another build than the
/// one the runtime lists: the report says which serves.
#[test]
fn a_model_serving_another_build_says_which() {
    let mut features = says(Some(true), true);
    features.version = Some("0.3.1".into());
    let text = present_diagnostics(parakeet(Some(features))).copy_text();
    assert_eq!(field_value(&text, "Running"), Some("0.3.1"), "{text}");
    let text = present_diagnostics(parakeet(Some(says(Some(true), true)))).copy_text();
    assert_eq!(field_value(&text, "Running"), None, "{text}");
}

/// The trigger: a store Parakeet older than word timings left a file's
/// speakers silently unlabelled.
#[test]
fn a_model_that_does_not_say_it_times_words_is_named_for_speaker_labels() {
    let report = present_diagnostics(labelling(parakeet(Some(says(None, true)))));
    let text = report.copy_text();
    assert_eq!(
        field_value(&text, "Features"),
        Some("word timings not reported, vocabulary yes"),
        "{text}"
    );
    assert_eq!(report.warnings().len(), 1, "{:?}", report.warnings());
    let warning = &report.warnings()[0];
    assert!(
        warning.cause.contains("myna-parakeet 0.3.2 (rev 30)"),
        "{warning:?}"
    );
    assert!(warning.remedy.contains("speaker labels"), "{warning:?}");
    assert!(text.contains(&warning.cause), "{text}");

    let report = present_diagnostics(labelling(parakeet(Some(says(Some(false), true)))));
    assert_eq!(report.warnings().len(), 1, "{:?}", report.warnings());
    assert!(report.warnings()[0].cause.contains("gives no word timings"));
}

/// Nothing labels speakers, so a model without word timings is no
/// problem; the fact is still in the report.
#[test]
fn word_timings_matter_only_where_a_setup_labels_speakers() {
    let report = present_diagnostics(parakeet(Some(says(Some(false), true))));
    assert!(report.warnings().is_empty(), "{:?}", report.warnings());
    assert_eq!(
        field_value(&report.copy_text(), "Features"),
        Some("word timings no, vocabulary yes")
    );
    // A setup on another model labels speakers: not this one's concern.
    let mut input = labelling(parakeet(Some(says(Some(false), true))));
    input.uses.setups[0].model = Some("myna-whisper".into());
    assert_eq!(present_diagnostics(input).warnings(), []);
}

#[test]
fn labelling_without_speaker_identification_is_named() {
    let mut input = labelling(parakeet(Some(says(Some(true), true))));
    input
        .daemon_report
        .as_mut()
        .unwrap()
        .features
        .as_mut()
        .unwrap()
        .diarization = false;
    let report = present_diagnostics(input);
    assert_eq!(report.warnings().len(), 1, "{:?}", report.warnings());
    assert!(
        report.warnings()[0]
            .cause
            .contains("Speaker identification is not installed"),
        "{:?}",
        report.warnings()
    );
    assert_eq!(
        field_value(&report.copy_text(), "Speaker identification"),
        Some("not connected")
    );
}

#[test]
fn speaker_identification_installed_but_not_answering_is_not_running() {
    let mut input = labelling(parakeet(Some(says(Some(true), true))));
    input
        .daemon_report
        .as_mut()
        .unwrap()
        .features
        .as_mut()
        .unwrap()
        .diarization = false;
    input
        .installed
        .push((&provider("myna-diarization", "0.1", "x2", "")).into());
    let report = present_diagnostics(input);
    assert_eq!(report.warnings().len(), 1, "{:?}", report.warnings());
    let warning = &report.warnings()[0];
    assert!(warning.cause.contains("is not running"), "{warning:?}");
    assert!(warning.remedy.contains("press Restart"), "{warning:?}");
    assert!(!warning.remedy.contains("sudo"), "{warning:?}");
    assert_eq!(
        field_value(&report.copy_text(), "Speaker identification"),
        Some("not running")
    );
}

#[test]
fn a_vocabulary_on_a_model_that_ignores_it_is_named() {
    let input = |vocabulary, dictation| DiagnosticInput {
        uses: Uses {
            vocabulary,
            setups: vec![SetupUse {
                model: Some("myna-parakeet".into()),
                dictation,
                speaker_labels: false,
            }],
        },
        ..parakeet(Some(says(Some(true), false)))
    };
    let report = present_diagnostics(input(true, true));
    assert_eq!(report.warnings().len(), 1, "{:?}", report.warnings());
    assert!(
        report.warnings()[0]
            .cause
            .contains("does not take the vocabulary")
    );
    assert_eq!(present_diagnostics(input(false, true)).warnings(), []);
    // Only dictation sends the vocabulary.
    assert_eq!(present_diagnostics(input(true, false)).warnings(), []);
}

/// A model that did not answer, or a daemon that does not publish what
/// models say, claims nothing either way.
#[test]
fn an_unknown_model_or_older_daemon_claims_nothing() {
    let mut silent = says(None, false);
    silent.answered = false;
    let report = present_diagnostics(labelling(parakeet(Some(silent))));
    assert!(report.warnings().is_empty(), "{:?}", report.warnings());
    assert_eq!(
        field_value(&report.copy_text(), "Features"),
        Some("did not answer")
    );
    let mut older = labelling(parakeet(None));
    older.daemon_report.as_mut().unwrap().features = None;
    let report = present_diagnostics(older);
    assert!(report.warnings().is_empty(), "{:?}", report.warnings());
    assert_eq!(field_value(&report.copy_text(), "Features"), None);
}

/// The report goes into public bug reports: what the user dictated,
/// their vocabulary and their setups' names never reach it.
#[test]
fn the_report_carries_no_vocabulary_or_setup_names() {
    let mut graph = myna_graphs::graphs::Graphs::shipped().graphs.remove(0);
    graph.name = "Therapy notes for Siobhan".into();
    graph.speaker_labels = true;
    graph.model.provider = Some("myna-parakeet".into());
    let settings = myna_settings::Settings {
        vocabulary: vec!["Oyelaran".into()],
        processing: myna_graphs::graphs::Graphs {
            graphs: vec![graph],
            active: None,
        },
        ..myna_settings::Settings::default()
    };
    let uses = Uses::from_settings(&settings);
    assert!(uses.vocabulary);
    assert_eq!(uses.setups[0].model.as_deref(), Some("myna-parakeet"));
    let text = present_diagnostics(DiagnosticInput {
        uses,
        ..parakeet(Some(says(None, false)))
    })
    .copy_text();
    for secret in ["Therapy", "Siobhan", "Oyelaran"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[test]
fn the_user_name_in_a_path_is_scrubbed() {
    let scrub = |value| scrub_user(value, "alice");
    assert_eq!(
        scrub("cannot open /media/alice/usb and /run/user/alice"),
        "cannot open /media/[user]/usb and /run/user/[user]"
    );
    assert_eq!(scrub("/media/alicex, malice"), "/media/alicex, malice");
    assert_eq!(scrub_user("/media/x", ""), "/media/x");
}

/// Every value from outside goes through the redaction, wherever it
/// lands in the report.
#[test]
fn outside_text_is_redacted_everywhere() {
    let home = gio::glib::home_dir().display().to_string();
    let mut input = running_daemon(Some(LastError {
        headline: "Model not running".into(),
        detail: format!("{home}/x token=qwzzkx"),
        at: String::new(),
    }));
    input.problems = vec![format!("Installed snaps: {home}/y token=qwzzkx")];
    input.daemon_report.as_mut().unwrap().backend_warning = Some(format!("{home}/z token=qwzzkx"));
    input.backends = vec![BackendDiagnostic {
        provider: "myna-parakeet".into(),
        problems: vec![format!("Model status: {home}/w token=qwzzkx")],
        ..BackendDiagnostic::default()
    }];
    let text = present_diagnostics(input).copy_text();
    assert!(!text.contains(&format!("{home}/")), "{text}");
    assert!(!text.contains("qwzzkx"), "{text}");
}

/// What a model, the daemon or a backend's services say about
/// themselves is outside text too, however it is worded.
#[test]
fn what_components_say_of_themselves_is_redacted() {
    let home = gio::glib::home_dir().display().to_string();
    let user = gio::glib::user_name().to_string_lossy().into_owned();
    let hostile = |what: &str| format!("{what} {home}/m /media/{user}/usb token=qwzzkx");
    let mut input = running_daemon(Some(LastError {
        headline: hostile("headline"),
        detail: String::new(),
        at: String::new(),
    }));
    input.backends = vec![BackendDiagnostic {
        provider: "myna-parakeet".into(),
        build: ComponentBuild {
            version: "0.3.2".into(),
            ..ComponentBuild::default()
        },
        connection: DiagnosticConnection::Connected,
        engine: Some(hostile("engine")),
        model: Some(hostile("model")),
        services: vec![hostile("service")],
        ..BackendDiagnostic::default()
    }];
    input.daemon_report.as_mut().unwrap().features = Some(Features {
        speech: vec![SpeechFeatures {
            provider: "myna-parakeet".into(),
            answered: true,
            version: Some(hostile("running")),
            ..SpeechFeatures::default()
        }],
        diarization: false,
        default_speech: None,
    });
    let text = present_diagnostics(input).copy_text();
    for what in ["headline", "engine", "model", "service", "running"] {
        assert!(text.contains(what), "{what} missing from {text}");
    }
    assert!(!text.contains(&format!("{home}/")), "{text}");
    assert!(!text.contains(&format!("/{user}/")), "{text}");
    assert!(!text.contains("qwzzkx"), "{text}");
}

/// Charles' laptop, 2026-12-11: myna-diarization and myna-whisper were
/// installed but not connected to myna:backend, and speaker labels went
/// silently. An installed provider or model that is not connected is
/// named, with what it leaves undone.
#[test]
fn an_installed_but_unconnected_component_is_named() {
    let mut input = labelling(parakeet(Some(says(Some(true), true))));
    input
        .daemon_report
        .as_mut()
        .unwrap()
        .features
        .as_mut()
        .unwrap()
        .diarization = false;
    input
        .installed
        .push((&provider("myna-diarization", "0.1", "3", ON)).into());
    input
        .installed
        .push((&provider("myna-whisper", "0.3.2", "40", ON)).into());
    input.backends.push(BackendDiagnostic {
        provider: "myna-whisper".into(),
        build: (&provider("myna-whisper", "0.3.2", "40", "")).into(),
        connection: DiagnosticConnection::NotConnected,
        ..BackendDiagnostic::default()
    });
    input.uses.setups.push(SetupUse {
        model: Some("myna-whisper".into()),
        dictation: true,
        speaker_labels: false,
    });
    input.feeding = Some(["myna-parakeet".to_owned()].into());
    let report = present_diagnostics(input);
    let causes: Vec<&str> = report.warnings().iter().map(|w| w.cause.as_str()).collect();
    assert_eq!(
        causes,
        [
            "myna-whisper 0.3.2 (rev 40) is installed but not connected",
            "myna-diarization 0.1 (rev 3) is installed but not connected",
        ],
        "{:?}",
        report.warnings()
    );
    assert!(report.warnings()[1].remedy.contains("label speakers"));
    let text = report.copy_text();
    assert!(
        text.contains(&format!(
            "  myna-diarization 0.1 (rev 3, {ON}) - Not connected\n"
        )),
        "{text}"
    );
}

/// A provider exists only to serve Myna, so one not connected is named
/// whatever the setups; one the runtime lists as connected is not. A model
/// not connected is named only where a setup names it (above).
#[test]
fn an_unconnected_provider_is_named_and_a_connected_one_is_not() {
    let mut input = parakeet(Some(says(Some(true), true)));
    input
        .installed
        .push((&provider("myna-text", "0.3.3", "7", ON)).into());
    input
        .installed
        .push((&provider("myna-diarization", "0.1", "3", ON)).into());
    input.feeding = Some(["myna-parakeet".to_owned(), "myna-diarization".to_owned()].into());
    let report = present_diagnostics(input);
    let causes: Vec<&str> = report.warnings().iter().map(|w| w.cause.as_str()).collect();
    assert_eq!(
        causes,
        ["myna-text 0.3.3 (rev 7) is installed but not connected"],
        "{:?}",
        report.warnings()
    );
    let text = report.copy_text();
    assert!(
        text.contains(&format!("  myna-diarization 0.1 (rev 3, {ON})\n")),
        "{text}"
    );
}

/// Settings names the channel its deb installs Myna's providers from, the
/// one a mismatch below is judged against.
#[test]
fn the_report_names_the_channel_settings_installs_from() {
    let text = present_diagnostics(DiagnosticInput {
        runtime: Some(RuntimeKind::Snap),
        update_channel: Some(ON.into()),
        ..DiagnosticInput::default()
    })
    .copy_text();
    assert_eq!(field_value(&text, "Snap channel"), Some(ON), "{text}");
    assert!(
        text.find("Snap channel").unwrap() < text.find("Onboarding").unwrap(),
        "{text}"
    );
}

fn elsewhere() -> &'static str {
    if ON == "latest/stable" {
        "latest/edge"
    } else {
        "latest/stable"
    }
}

/// A Myna provider following another channel is another build than this
/// Settings was made with: one warning names each, with its channel.
#[test]
fn mynas_providers_on_another_channel_are_named_with_it() {
    let mut input = parakeet(Some(says(Some(true), true)));
    input.installed[0].channel = Some(elsewhere().into());
    input.installed[1].channel = Some("latest/edge/other".into());
    input
        .installed
        .push((&provider("myna-text", "0.3.3", "7", elsewhere())).into());
    input
        .installed
        .push((&provider("myna-diarization", "0.1", "x2", "")).into());
    input
        .installed
        .push((&provider("firefox", "140", "9", "latest/beta")).into());
    input
        .installed
        .push((&provider("myna-whisper", "0.3.3", "40", ON)).into());
    let report = present_diagnostics(input);
    let warnings: Vec<&Warning> = report
        .warnings()
        .iter()
        .filter(|w| w.cause.contains("channel"))
        .collect();
    assert_eq!(warnings.len(), 1, "{:?}", report.warnings());
    assert_eq!(
        warnings[0].cause,
        format!(
            "myna ({}), myna-parakeet (latest/edge/other), myna-text ({}) follow another channel than {ON}",
            elsewhere(),
            elsewhere()
        )
    );
    assert!(warnings[0].remedy.contains(ON), "{:?}", warnings[0]);
    assert!(!warnings[0].remedy.contains("snap "), "{:?}", warnings[0]);
    let text = report.copy_text();
    assert!(text.contains(&warnings[0].cause), "{text}");
}

#[test]
fn one_provider_on_another_channel_is_named_alone() {
    let mut input = parakeet(Some(says(Some(true), true)));
    input.installed[1].channel = Some(elsewhere().into());
    let report = present_diagnostics(input);
    let causes: Vec<&str> = report.warnings().iter().map(|w| w.cause.as_str()).collect();
    assert_eq!(
        causes,
        [format!(
            "myna-parakeet ({}) follows another channel than {ON}",
            elsewhere()
        )
        .as_str()],
    );
}

/// Installed from a file, a provider follows no channel: it is no drift.
#[test]
fn providers_on_the_channel_or_on_none_are_not_named() {
    let mut input = parakeet(Some(says(Some(true), true)));
    input.installed[1].channel = None;
    let report = present_diagnostics(input);
    assert!(report.warnings().is_empty(), "{:?}", report.warnings());
}

/// A runtime that is not a provider names its builds without provider words: no
/// channel line, and one version where Settings and the daemon are one
/// package.
#[test]
fn a_native_runtime_report_has_no_provider_terms_and_one_version() {
    let mut input = running_daemon(None);
    input.runtime = Some(RuntimeKind::Native);
    input.version_skew = false;
    input.installed = vec![ComponentBuild {
        name: "myna".into(),
        packaging: RuntimeKind::Native,
        version: "0.4.0".into(),
        detail: None,
        channel: None,
    }];
    let text = present_diagnostics(input).copy_text();
    assert!(!text.to_lowercase().contains("snap"), "{text}");
    assert_eq!(field_value(&text, "Version"), None, "{text}");
    assert!(field_value(&text, "Memory").is_some(), "{text}");
}
