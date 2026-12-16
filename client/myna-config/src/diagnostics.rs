//! Pure presenter for the About/Diagnostics page and the refresh budgets.
//!
//! GTK-independent so it can be exercised headlessly. The report is built from
//! facts this crate produces itself - machine shape, process memory, engine and
//! model names, versions - plus error text from outside: the daemon's last
//! error detail, gnome-shell's extension error and each backend surface's
//! failure. None of those sources carries audio or dictated text, so the
//! privacy contract holds by construction; error text only goes through
//! [`redact_text`] for secrets and the user's home directory.

use std::fmt::Write as _;
use std::time::Duration;

use crate::machine::{
    AudioDrops, DaemonReport, InputLevels, InputReport, LastError, MachineFacts, ProcessMemory,
    SystemFacts, bytes,
};
use crate::onboarding::{ExtensionCopy, ExtensionReport, input_method_holds};
use crate::performance::{
    ClockClass, ClockVerdict, PerformanceFacts, PressureWarning, assess_clock, assess_pressure,
};
use myna_graphs::features::{Features, SpeechFeatures};
use myna_platform::components::{Blocker, ComponentStatus, Purpose};

/// Upper bound on subprocess spawns required to refresh a single backend
/// snapshot: `snap info`, at most four prioritized modelctl candidate probes,
/// and the four modelctl data commands (status, get, list-models,
/// list-engines).
pub const BACKEND_REFRESH_PROCESS_BUDGET: usize = 9;

const PLACEHOLDER_REDACTED: &str = "[redacted]";

/// Substrings that mark a `--flag=value` (or `flag=value`) pair as carrying a
/// secret whose value must be scrubbed.
const SENSITIVE_KEY_SUBSTRINGS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "auth",
    "credential",
    "cookie",
    "api-key",
    "apikey",
];

/// One installed snap as `GET /v2/snaps` lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct InstalledSnap {
    pub name: String,
    pub version: String,
    /// `x1` and up for one installed from a file.
    #[serde(default)]
    pub revision: String,
    /// The channel it follows; empty for one installed from a file.
    #[serde(default, rename = "tracking-channel")]
    pub channel: String,
}

impl InstalledSnap {
    /// What a bug report needs to name the build: `0.3.2 (rev 30,
    /// latest/stable)`.
    pub fn build(&self) -> String {
        build(&self.version, &self.revision, &self.channel)
    }
}

/// `version (rev N, channel)`, leaving out what is unknown.
fn build(version: &str, revision: &str, channel: &str) -> String {
    let mut detail = Vec::new();
    if !revision.is_empty() {
        detail.push(format!("rev {revision}"));
    }
    if !channel.is_empty() {
        detail.push(channel.to_owned());
    }
    match (version.is_empty(), detail.is_empty()) {
        (_, true) => version.to_owned(),
        (true, false) => format!("({})", detail.join(", ")),
        (false, false) => format!("{version} ({})", detail.join(", ")),
    }
}

/// What the user's setups need of the models: whether, never what. No
/// setup name, model choice the user typed or vocabulary word is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Uses {
    /// The vocabulary has words.
    pub vocabulary: bool,
    pub setups: Vec<SetupUse>,
}

/// One setup, as far as drift is concerned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupUse {
    /// The model snap it runs on; `None` for Myna's own, the one used for
    /// dictation.
    pub model: Option<String>,
    /// A dictation setup: the only kind that sends the vocabulary.
    pub dictation: bool,
    pub speaker_labels: bool,
}

impl Uses {
    pub fn from_settings(settings: &myna_settings::Settings) -> Self {
        Self {
            vocabulary: !settings.vocabulary.is_empty(),
            setups: settings
                .processing
                .graphs
                .iter()
                .map(|graph| SetupUse {
                    model: myna_graphs::graphs::model_snap(
                        graph.model.snap.clone(),
                        settings.speech_model.clone(),
                    ),
                    dictation: graph.kind == myna_graphs::graphs::Kind::Dictation,
                    speaker_labels: graph.speaker_labels,
                })
                .collect(),
        }
    }

    /// The setups that run on `backend`.
    fn on<'a>(&'a self, backend: &'a BackendDiagnostic) -> impl Iterator<Item = &'a SetupUse> {
        self.setups.iter().filter(move |setup| match &setup.model {
            Some(model) => *model == backend.snap_name,
            None => backend.used_for_dictation,
        })
    }
}

/// Per-backend diagnostic summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendDiagnostic {
    pub snap_name: String,
    pub version: String,
    pub revision: String,
    pub channel: String,
    pub connection: DiagnosticConnection,
    /// Connected, and the model dictation uses.
    pub used_for_dictation: bool,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub services: Vec<String>,
    pub memory: Option<ProcessMemory>,
    /// One already-worded sentence per problem. Never a command line.
    pub problems: Vec<String>,
}

/// Connection state rendered in diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiagnosticConnection {
    Connected,
    #[default]
    NotConnected,
}

/// Aggregated inputs to the diagnostics presenter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticInput {
    pub inventory_complete: bool,
    pub installed_snaps: Vec<InstalledSnap>,
    pub system: Option<SystemFacts>,
    pub machine: Option<MachineFacts>,
    pub daemon: Option<ProcessMemory>,
    /// What the running daemon publishes; `None` when it is not reachable.
    pub daemon_report: Option<DaemonReport>,
    /// Which copy of the shell extension runs; `None` when not read.
    pub extension: Option<ExtensionReport>,
    /// The desktop's other pieces, where it has no extension to report on.
    pub desktop: Vec<crate::platform::ComponentFact>,
    /// `None` until the probe has run once; the report says so rather than
    /// claiming a clock it did not measure.
    pub performance: Option<PerformanceFacts>,
    pub backends: Vec<BackendDiagnostic>,
    pub problems: Vec<String>,
    /// What the setups need of the models, for naming one that lacks it.
    pub uses: Uses,
    /// The snaps `myna:backend` is connected to, as snapd says; `None` when
    /// it was not read.
    pub feeding: Option<std::collections::BTreeSet<String>>,
}

/// Which onboarding state the About/Diagnostics page should surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingState {
    /// The Myna snap itself is not installed.
    NoMyna,
    /// The Myna snap is installed but no backend snap has been seen.
    NoBackend,
    /// A model is installed but none is connected to `myna:backend`, so
    /// dictation fails with "Model not connected".
    NoModelConnected,
    /// Everything is set up but the desktop's `IBus` cannot be typed through:
    /// not set up, not installed, or another input method in its place.
    NoInputMethod,
    /// Nothing to onboard; at least one discovered model is connected.
    Ready,
    /// Installation state could not be determined.
    Unavailable,
}

/// One thing that will make dictation slow or a setup fall short, already
/// worded for the page. Unlike a problem, a warning does not block the ready
/// state: the machine is set up, it is just not currently delivering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    /// What is wrong, one sentence.
    pub cause: String,
    /// What to do about it, one sentence.
    pub remedy: String,
}

/// Output of the diagnostics presenter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticReport {
    onboarding: OnboardingState,
    warnings: Vec<Warning>,
    body: String,
    hanging: Vec<usize>,
}

impl DiagnosticReport {
    pub fn onboarding(&self) -> OnboardingState {
        self.onboarding
    }

    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    pub fn copy_text(&self) -> String {
        self.body.clone()
    }

    /// Per line of [`Self::copy_text`], the column its wrapped continuation
    /// lines align to: a field's value column, else the line's own indent.
    pub fn continuation_columns(&self) -> &[usize] {
        &self.hanging
    }
}

/// The issue form `.github/ISSUE_TEMPLATE/report.yml` describes.
const ISSUE_FORM: &str = "https://github.com/canonical/myna/issues/new?template=report.yml";

/// GitHub answers 414 to a URL much past 8 KB; this leaves it headroom.
const ISSUE_URL_BUDGET: usize = 7_500;

/// A new issue on the report form, its diagnostics field holding `report`;
/// `None` when the report is too long for a URL GitHub accepts.
pub fn issue_url(report: &str) -> Option<String> {
    let url = prefilled_issue(report);
    (url.len() <= ISSUE_URL_BUDGET).then_some(url)
}

/// The report form for a report that went to the clipboard instead.
pub fn issue_paste_url() -> String {
    prefilled_issue(&gettextrs::gettext(
        "Paste the diagnostics report from your clipboard here.",
    ))
}

fn prefilled_issue(text: &str) -> String {
    format!("{ISSUE_FORM}&diagnostics={}", form_encode(text))
}

/// `application/x-www-form-urlencoded`, which GitHub decodes prefilled form
/// fields from: a space is `+`, the alignment padding costing one byte each.
fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            _ => {
                let _written = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// Coalesces user-initiated refreshes. There is no periodic refresh.
pub const REFRESH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Produce the diagnostics report for the given input.
#[expect(
    clippy::needless_pass_by_value,
    reason = "public API takes owned DiagnosticInput snapshot"
)]
pub fn present_diagnostics(input: DiagnosticInput) -> DiagnosticReport {
    let onboarding = classify_onboarding(&input);
    let mut warnings = input
        .performance
        .as_ref()
        .map(performance_warnings)
        .unwrap_or_default();
    if let Some(InputReport::Levels(levels)) = input.daemon_report.as_ref().and_then(|r| r.input) {
        warnings.extend(input_warnings(levels));
    }
    warnings.extend(drift_warnings(&input));
    let (body, hanging) = align_fields(&render_body(&input, onboarding, &warnings));
    DiagnosticReport {
        onboarding,
        warnings,
        body,
        hanging,
    }
}

/// An offset this large is a driver or hardware fault: a working input sits
/// near -80 dBFS, issue #64's at -13.
const OFFSET_WARNING_DB: i32 = -40;

/// Below this SNR the models start losing words; the daemon warns at the
/// same point (`MIN_SNR_DB` in myna-desktop's controller).
const SNR_WARNING_DB: i32 = 10;

fn input_warnings(levels: InputLevels) -> Vec<Warning> {
    let mut warnings = Vec::new();
    if levels.offset_db >= OFFSET_WARNING_DB {
        warnings.push(Warning {
            cause: format!(
                "{} ({} dBFS)",
                gettextrs::gettext("The microphone has a large DC offset"),
                levels.offset_db
            ),
            remedy: gettextrs::gettext(
                "It costs headroom and points to an audio driver fault. Try another input in the system sound settings.",
            ),
        });
    }
    if let Some(snr) = levels.snr_db.filter(|&snr| snr < SNR_WARNING_DB) {
        warnings.push(Warning {
            cause: format!(
                "{} (SNR {snr} dB)",
                gettextrs::gettext("Background noise was high in the last dictation"),
            ),
            remedy: gettextrs::gettext(
                "Noise this close to the voice costs words. Move away from it or use a headset microphone.",
            ),
        });
    }
    warnings
}

/// What each connected model says it does, from the daemon; `None` when the
/// daemon is not running or predates `Features`.
fn features(input: &DiagnosticInput) -> Option<&Features> {
    input.daemon_report.as_ref()?.features.as_ref()
}

fn speech_features<'a>(
    features: &'a Features,
    backend: &BackendDiagnostic,
) -> Option<&'a SpeechFeatures> {
    features
        .speech
        .iter()
        .find(|speech| speech.snap == backend.snap_name)
}

/// A component that lacks what a setup needs of it, named with what stops
/// working. Judged on what each says it does, never on version strings: a
/// store model runs another version than the daemon by design. A model that
/// did not answer, or a daemon that does not say, claims nothing.
fn drift_warnings(input: &DiagnosticInput) -> Vec<Warning> {
    let mut warnings = unconnected_warnings(input);
    warnings.extend(channel_warning(input));
    let Some(features) = features(input) else {
        return warnings;
    };
    let mut labelled = false;
    for backend in &input.backends {
        if backend.connection != DiagnosticConnection::Connected {
            continue;
        }
        let labels = input.uses.on(backend).any(|setup| setup.speaker_labels);
        labelled |= labels;
        let Some(speech) = speech_features(features, backend).filter(|s| s.answered) else {
            continue;
        };
        let model = format!(
            "{} {}",
            backend.snap_name,
            build(&backend.version, &backend.revision, "")
        );
        if labels {
            match speech.timestamps {
                Some(true) => {}
                Some(false) => warnings.push(Warning {
                    // TRANSLATORS: {model} is a speech model's snap and build, such as "myna-parakeet 0.3.2 (rev 30)".
                    cause: gettextrs::gettext("{model} gives no word timings")
                        .replace("{model}", &model),
                    remedy: gettextrs::gettext(
                        "Setups on it that label speakers leave them unlabelled. Choose another speech model for them.",
                    ),
                }),
                None => warnings.push(Warning {
                    // TRANSLATORS: {model} is a speech model's snap and build, such as "myna-parakeet 0.3.2 (rev 30)".
                    cause: gettextrs::gettext("{model} does not say whether it gives word timings")
                        .replace("{model}", &model),
                    remedy: gettextrs::gettext(
                        "It is older than this Myna, and speaker labels may not work on it. Update it.",
                    ),
                }),
            }
        }
        let vocabulary =
            input.uses.vocabulary && input.uses.on(backend).any(|setup| setup.dictation);
        if vocabulary && !speech.keywords {
            warnings.push(Warning {
                // TRANSLATORS: {model} is a speech model's snap and build, such as "myna-parakeet 0.3.2 (rev 30)".
                cause: gettextrs::gettext("{model} does not take the vocabulary")
                    .replace("{model}", &model),
                remedy: gettextrs::gettext(
                    "Words in your vocabulary are not used when dictating with it.",
                ),
            });
        }
    }
    let diarizer = input
        .installed_snaps
        .iter()
        .find(|snap| myna_core::diarization::CURATED.contains(&snap.name.as_str()));
    let diarizer_installed = diarizer.is_some();
    // Unconnected is already named by `unconnected_warnings`.
    let diarizer_connected = diarizer.is_some_and(|snap| {
        input
            .feeding
            .as_ref()
            .is_none_or(|feeding| feeding.contains(&snap.name))
    });
    if labelled && !features.diarization && (diarizer_connected || !diarizer_installed) {
        warnings.push(if diarizer_installed {
            Warning {
                cause: gettextrs::gettext("Speaker identification is not running"),
                remedy: gettextrs::gettext(
                    "It is installed, but the daemon finds no provider, so setups that label speakers leave them unlabelled. Open a setup that labels speakers and press Restart on its Speaker identification row.",
                ),
            }
        } else {
            Warning {
                cause: gettextrs::gettext("Speaker identification is not installed"),
                remedy: gettextrs::gettext(
                    "Setups that label speakers leave them unlabelled. Open a setup that labels speakers and press Install on its Speaker identification row.",
                ),
            }
        });
    }
    warnings
}

/// Myna's snaps that follow another channel than the one this Settings
/// installs from, so another build than it was made with: one warning
/// naming each. One installed from a file follows none and is not named.
fn channel_warning(input: &DiagnosticInput) -> Option<Warning> {
    let channel = crate::snap_install::INSTALL_CHANNEL;
    let elsewhere: Vec<String> = input
        .installed_snaps
        .iter()
        .filter(|snap| {
            snap.name == "myna"
                || myna_core::language::ModelFamily::from_snap_name(&snap.name).is_some()
                || is_provider(&snap.name)
        })
        .filter(|snap| !snap.channel.is_empty() && snap.channel != channel)
        .map(|snap| format!("{} ({})", snap.name, redact_text(&snap.channel)))
        .collect();
    let count = u32::try_from(elsewhere.len()).unwrap_or(u32::MAX);
    (count > 0).then(|| Warning {
        // TRANSLATORS: {snaps} lists snaps with their channels, such as "myna (latest/edge)"; {channel} is one such as "latest/edge/main".
        cause: gettextrs::ngettext(
            "{snaps} follows another channel than {channel}",
            "{snaps} follow another channel than {channel}",
            count,
        )
        .replace("{snaps}", &elsewhere.join(", "))
        .replace("{channel}", channel),
        // TRANSLATORS: {channel} is a snap channel, such as "latest/edge/main".
        remedy: gettextrs::ngettext(
            "It may be another build than this Myna Settings. Switch it to {channel}.",
            "They may be another build than this Myna Settings. Switch them to {channel}.",
            count,
        )
        .replace("{channel}", channel),
    })
}

/// An installed component `myna:backend` is not connected to, which Myna
/// therefore cannot reach: every provider, since it exists only to serve
/// Myna, and a speech model a setup names. snapd's word, not the daemon's,
/// so a component it never saw is named too. Nothing when snapd was not read.
fn unconnected_warnings(input: &DiagnosticInput) -> Vec<Warning> {
    let Some(feeding) = &input.feeding else {
        return Vec::new();
    };
    let cause = |name: &str, snap: Option<&InstalledSnap>| {
        let build = snap.map_or(String::new(), |snap| {
            build(&snap.version, &snap.revision, "")
        });
        // TRANSLATORS: {component} is a snap and its build, such as "myna-diarization 0.1 (rev 3)".
        gettextrs::gettext("{component} is installed but not connected")
            .replace("{component}", format!("{name} {build}").trim_end())
    };
    let mut warnings = Vec::new();
    for backend in &input.backends {
        let named = input
            .uses
            .setups
            .iter()
            .any(|setup| setup.model.as_deref() == Some(&backend.snap_name));
        if named && !feeding.contains(&backend.snap_name) {
            let snap = input
                .installed_snaps
                .iter()
                .find(|snap| snap.name == backend.snap_name);
            warnings.push(Warning {
                cause: cause(&backend.snap_name, snap),
                remedy: gettextrs::gettext(
                    "Setups that use it cannot run. Choose it again in a setup's speech model to connect it.",
                ),
            });
        }
    }
    for snap in &input.installed_snaps {
        if !is_provider(&snap.name) || feeding.contains(&snap.name) {
            continue;
        }
        let remedy = if myna_core::diarization::CURATED.contains(&snap.name.as_str()) {
            gettextrs::gettext(
                "Setups that label speakers leave them unlabelled until it is connected to Myna.",
            )
        } else {
            gettextrs::gettext("What it provides is not offered until it is connected to Myna.")
        };
        warnings.push(Warning {
            cause: cause(&snap.name, Some(snap)),
            remedy,
        });
    }
    warnings
}

fn performance_warnings(facts: &PerformanceFacts) -> Vec<Warning> {
    let mut warnings = Vec::new();
    match assess_clock(&facts.clock) {
        ClockVerdict::Unknown | ClockVerdict::Healthy => {}
        ClockVerdict::SoftwareCap {
            cpu,
            policy_max_khz,
            hardware_max_khz,
        } => warnings.push(Warning {
            cause: format!(
                "{} (cpu{} {} {} {} {})",
                gettextrs::gettext("The CPU clock is capped by system policy"),
                cpu,
                gettextrs::gettext("limited to"),
                ghz(policy_max_khz),
                gettextrs::gettext("of"),
                ghz(hardware_max_khz),
            ),
            remedy: gettextrs::gettext(
                "Dictation will be slow. A power tool has capped the CPU clock.",
            ),
        }),
        ClockVerdict::LowPowerProfile {
            cpu,
            achieved_khz,
            hardware_max_khz,
        } => warnings.push(Warning {
            cause: format!(
                "{} ({})",
                gettextrs::gettext("The power profile is set to low-power"),
                reached(cpu, achieved_khz, hardware_max_khz),
            ),
            remedy: gettextrs::gettext(
                "Dictation will be slow. Switch to Balanced or Performance in the system power settings.",
            ),
        }),
        ClockVerdict::FirmwareClamp {
            cpu,
            achieved_khz,
            hardware_max_khz,
        } => warnings.push(Warning {
            cause: format!(
                "{} ({})",
                gettextrs::gettext("Firmware is holding the CPU at its lowest clock"),
                reached(cpu, achieved_khz, hardware_max_khz),
            ),
            remedy: gettextrs::gettext(
                "Dictation will be slow. Unplug the charger, wait a few seconds, and plug it back in. If that does not help, power off fully and start again.",
            ),
        }),
    }
    for warning in facts.pressure.map(assess_pressure).unwrap_or_default() {
        warnings.push(match warning {
            PressureWarning::Memory(stall) => Warning {
                cause: format!(
                    "{} ({})",
                    gettextrs::gettext("The system is short of memory"),
                    stalled(stall)
                ),
                remedy: gettextrs::gettext(
                    "Dictation will stutter. Close applications until the machine stops swapping.",
                ),
            },
            PressureWarning::Io(stall) => Warning {
                cause: format!(
                    "{} ({})",
                    gettextrs::gettext("Disk activity is stalling the system"),
                    stalled(stall)
                ),
                remedy: gettextrs::gettext(
                    "Dictation will stutter. Wait for the transfer or indexing to finish.",
                ),
            },
            PressureWarning::Cpu(stall) => Warning {
                cause: format!(
                    "{} ({})",
                    gettextrs::gettext("Other programs are saturating the CPU"),
                    stalled(stall)
                ),
                remedy: gettextrs::gettext(
                    "Dictation will be slow. Pause the build or workload before dictating.",
                ),
            },
        });
    }
    warnings
}

fn reached(cpu: u32, achieved_khz: u64, hardware_max_khz: u64) -> String {
    format!(
        "cpu{cpu} {} {} {} {}",
        gettextrs::gettext("reached"),
        ghz(achieved_khz),
        gettextrs::gettext("of"),
        ghz(hardware_max_khz)
    )
}

/// A pressure-stall share, from hundredths of a percent.
fn stalled(hundredths: u32) -> String {
    format!(
        "{} {}",
        percent(hundredths),
        gettextrs::gettext("of the last 10 s stalled")
    )
}

/// A share in hundredths of a percent, as "1.05%".
fn percent(hundredths: u32) -> String {
    format!("{}.{:02}%", hundredths / 100, hundredths % 100)
}

fn ghz(khz: u64) -> String {
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "CPU frequency kHz to f64 GHz display"
    )]
    let ghz = khz as f64 / 1_000_000.0;
    format!("{ghz:.2} GHz")
}

fn classify_onboarding(input: &DiagnosticInput) -> OnboardingState {
    if !input.inventory_complete || !input.problems.is_empty() {
        return OnboardingState::Unavailable;
    }
    let has_myna = input.installed_snaps.iter().any(|snap| snap.name == "myna");
    if !has_myna {
        return OnboardingState::NoMyna;
    }
    if input.backends.is_empty() {
        return OnboardingState::NoBackend;
    }
    if input
        .backends
        .iter()
        .all(|backend| backend.connection == DiagnosticConnection::NotConnected)
    {
        return OnboardingState::NoModelConnected;
    }
    if input_method_held(input).is_some() {
        return OnboardingState::NoInputMethod;
    }
    OnboardingState::Ready
}

/// The desktop's input method, when nothing can be typed through it.
fn input_method_held(input: &DiagnosticInput) -> Option<ComponentStatus> {
    input
        .desktop
        .iter()
        .find(|fact| fact.purpose == Purpose::TextInput && input_method_holds(fact.status))
        .map(|fact| fact.status)
}

/// Localized, user-facing label for an onboarding state.
pub fn onboarding_state_label(state: OnboardingState) -> String {
    match state {
        OnboardingState::NoMyna => gettextrs::gettext("Dictation is not installed"),
        OnboardingState::NoBackend => gettextrs::gettext("No model installed"),
        OnboardingState::NoModelConnected => gettextrs::gettext("No model connected"),
        OnboardingState::NoInputMethod => gettextrs::gettext("No input method set up"),
        OnboardingState::Ready => gettextrs::gettext("Ready"),
        OnboardingState::Unavailable => gettextrs::gettext("Installation status unavailable"),
    }
}

/// Localized, user-facing label for a backend connection state.
pub fn diagnostic_connection_label(connection: DiagnosticConnection) -> String {
    match connection {
        DiagnosticConnection::Connected => gettextrs::gettext("Connected"),
        DiagnosticConnection::NotConnected => gettextrs::gettext("Not connected"),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
fn render_body(
    input: &DiagnosticInput,
    onboarding: OnboardingState,
    warnings: &[Warning],
) -> String {
    let mut out = String::new();
    out.push_str(&gettextrs::gettext("Myna Settings"));
    out.push(' ');
    out.push_str(env!("MYNA_VERSION"));
    out.push('\n');
    field(
        &mut out,
        &gettextrs::gettext("Snap channel"),
        crate::snap_install::INSTALL_CHANNEL,
    );
    out.push_str(&gettextrs::gettext("Onboarding"));
    out.push_str(": ");
    out.push_str(&onboarding_state_label(onboarding));
    out.push('\n');

    if let Some(system) = &input.system {
        out.push('\n');
        out.push_str(&gettextrs::gettext("System"));
        out.push_str(":\n");
        field(
            &mut out,
            &gettextrs::gettext("OS"),
            &format!(
                "{}, {} {}",
                system.os,
                gettextrs::gettext("kernel"),
                system.kernel
            ),
        );
        let desktop = match &system.shell {
            Some(version) => format!("{}, GNOME Shell {version}", system.desktop),
            None => system.desktop.clone(),
        };
        field(&mut out, &gettextrs::gettext("Desktop"), &desktop);
        if !system.languages.is_empty() {
            field(
                &mut out,
                &gettextrs::gettext("Languages"),
                &system.languages.join(", "),
            );
        }
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Machine"));
    out.push_str(":\n");
    match &input.machine {
        Some(machine) => {
            field(&mut out, &gettextrs::gettext("CPU"), &machine.cpu);
            field(&mut out, &gettextrs::gettext("Memory"), &machine.memory);
            if machine.gpus.is_empty() {
                field(
                    &mut out,
                    &gettextrs::gettext("GPU"),
                    &gettextrs::gettext("none"),
                );
            }
            for gpu in &machine.gpus {
                field(&mut out, &gettextrs::gettext("GPU"), gpu);
            }
        }
        None => field(
            &mut out,
            &gettextrs::gettext("CPU"),
            &gettextrs::gettext("(no model answered show-machine)"),
        ),
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Performance"));
    out.push_str(":\n");
    match &input.performance {
        Some(facts) => {
            if facts.clock.classes.is_empty() {
                field(
                    &mut out,
                    &gettextrs::gettext("Clock"),
                    &gettextrs::gettext("(no cpufreq information)"),
                );
            }
            for class in &facts.clock.classes {
                field(
                    &mut out,
                    &gettextrs::gettext("Clock"),
                    &clock_summary(class),
                );
            }
            if let Some(profile) = &facts.clock.power.platform_profile {
                field(&mut out, &gettextrs::gettext("Profile"), profile);
            }
            if let Some(power) = power_summary(&facts.clock.power) {
                field(&mut out, &gettextrs::gettext("Power"), &power);
            }
            if let Some(pressure) = facts.pressure {
                field(
                    &mut out,
                    &gettextrs::gettext("Pressure"),
                    &gettextrs::gettext(
                        // TRANSLATORS: {cpu}, {memory} and {io} are shares such as "0.03%"; cpu, memory and io are kernel resource names, keep them.
                        "cpu {cpu}, memory {memory}, io {io} of the last 10 s stalled",
                    )
                    .replace("{cpu}", &percent(pressure.cpu_some))
                    .replace("{memory}", &percent(pressure.memory_some))
                    .replace("{io}", &percent(pressure.io_full)),
                );
            }
        }
        None => field(
            &mut out,
            &gettextrs::gettext("Clock"),
            &gettextrs::gettext("(not measured yet)"),
        ),
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Daemon"));
    out.push_str(":\n");
    let myna = input
        .installed_snaps
        .iter()
        .find(|snap| snap.name == "myna");
    match (myna, input.daemon) {
        (Some(snap), Some(memory)) => {
            field(&mut out, &gettextrs::gettext("Version"), &snap.build());
            field(
                &mut out,
                &gettextrs::gettext("Memory"),
                &memory_summary(memory),
            );
            let report = input.daemon_report.clone().unwrap_or_default();
            if let Some(drops) = report.drops {
                field(
                    &mut out,
                    &gettextrs::gettext("Audio"),
                    &drops_summary(drops),
                );
            }
            if let Some(input) = report.input {
                field(
                    &mut out,
                    &gettextrs::gettext("Input"),
                    &input_summary(input),
                );
            }
            field(
                &mut out,
                &gettextrs::gettext("Last error"),
                &last_error_summary(report.last_error.as_ref()),
            );
        }
        (Some(snap), None) => {
            field(&mut out, &gettextrs::gettext("Version"), &snap.build());
            field(
                &mut out,
                &gettextrs::gettext("Process"),
                &gettextrs::gettext("not running"),
            );
        }
        (None, _) => field(
            &mut out,
            &gettextrs::gettext("Version"),
            &gettextrs::gettext("not installed"),
        ),
    }
    if let Some(extension) = &input.extension {
        field(
            &mut out,
            &gettextrs::gettext("Shell extension"),
            &extension_summary(extension),
        );
    }
    for fact in &input.desktop {
        field(
            &mut out,
            &component_label(fact.purpose),
            &component_summary(fact.purpose, fact.status),
        );
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Models"));
    out.push_str(":\n");
    if input.backends.is_empty() {
        out.push_str("  ");
        out.push_str(&gettextrs::gettext("(none discovered)"));
        out.push('\n');
    }
    for backend in &input.backends {
        out.push_str("  ");
        out.push_str(&backend.snap_name);
        let installed = build(&backend.version, &backend.revision, &backend.channel);
        if !installed.is_empty() {
            out.push(' ');
            out.push_str(&installed);
        }
        out.push_str(" - ");
        out.push_str(&if backend.used_for_dictation {
            gettextrs::gettext("Connected, used for dictation")
        } else {
            diagnostic_connection_label(backend.connection)
        });
        out.push('\n');
        field(
            &mut out,
            &gettextrs::gettext("Engine"),
            &backend
                .engine
                .as_deref()
                .map_or_else(|| gettextrs::gettext("none selected"), redact_text),
        );
        if let Some(model) = &backend.model {
            field(&mut out, &gettextrs::gettext("Model"), &redact_text(model));
        }
        let speech = features(input).and_then(|features| speech_features(features, backend));
        if let Some(running) = speech
            .and_then(|speech| speech.version.as_deref())
            .filter(|running| *running != backend.version)
        {
            field(
                &mut out,
                &gettextrs::gettext("Running"),
                &redact_text(running),
            );
        }
        if let Some(speech) = speech {
            field(
                &mut out,
                &gettextrs::gettext("Features"),
                &features_summary(speech),
            );
        }
        if !backend.services.is_empty() {
            field(
                &mut out,
                &gettextrs::gettext("Services"),
                &redact_text(&backend.services.join(", ")),
            );
        }
        if let Some(memory) = backend.memory {
            field(
                &mut out,
                &gettextrs::gettext("Memory"),
                &memory_summary(memory),
            );
        }
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Providers"));
    out.push_str(":\n");
    let providers: Vec<&InstalledSnap> = input
        .installed_snaps
        .iter()
        .filter(|snap| is_provider(&snap.name))
        .collect();
    if providers.is_empty() {
        out.push_str("  ");
        out.push_str(&gettextrs::gettext("(none installed)"));
        out.push('\n');
    }
    for snap in providers {
        let _written = write!(out, "  {} {}", snap.name, snap.build());
        if input
            .feeding
            .as_ref()
            .is_some_and(|feeding| !feeding.contains(&snap.name))
        {
            out.push_str(" - ");
            out.push_str(&diagnostic_connection_label(
                DiagnosticConnection::NotConnected,
            ));
        }
        out.push('\n');
    }
    if let Some(features) = features(input) {
        field(
            &mut out,
            &gettextrs::gettext("Speaker identification"),
            &if features.diarization {
                gettextrs::gettext("connected")
            } else if input
                .installed_snaps
                .iter()
                .any(|snap| myna_core::diarization::CURATED.contains(&snap.name.as_str()))
            {
                gettextrs::gettext("not running")
            } else {
                gettextrs::gettext("not connected")
            },
        );
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Problems"));
    out.push_str(":\n");
    let not_connected = (onboarding == OnboardingState::NoModelConnected)
        .then(|| gettextrs::gettext("No model is connected. Choose one to use for dictation."));
    let no_input_method = input_method_held(input).map(|status| match status {
        ComponentStatus::Unavailable => gettextrs::gettext(
            "IBus is not installed, so Myna cannot type. Install the “ibus” package, then log out and back in.",
        ),
        ComponentStatus::Blocked(_) => gettextrs::gettext(
            "Another input method is in use, and Dictation types through IBus. Choose IBus in the system settings.",
        ),
        ComponentStatus::Active
        | ComponentStatus::ActiveAfterRelogin
        | ComponentStatus::Inactive
        | ComponentStatus::NeedsRelogin
        | ComponentStatus::Failed => {
            gettextrs::gettext("IBus is not set up, so Myna cannot type. Set up Dictation to turn it on.")
        }
    });
    let backend_warning = input
        .daemon_report
        .as_ref()
        .and_then(|report| report.backend_warning.as_ref());
    // Problems from outside are worded by their callers; redacted again here
    // so nothing reaches a public report unredacted.
    let problems: Vec<String> = input
        .problems
        .iter()
        .chain(not_connected.as_ref())
        .chain(no_input_method.as_ref())
        .chain(backend_warning)
        .chain(input.backends.iter().flat_map(|backend| &backend.problems))
        .map(|problem| redact_text(problem))
        .collect();
    if problems.is_empty() {
        out.push_str("  ");
        out.push_str(&gettextrs::gettext("(none)"));
        out.push('\n');
    }
    for problem in &problems {
        out.push_str("  ");
        out.push_str(problem);
        out.push('\n');
    }

    out.push('\n');
    out.push_str(&gettextrs::gettext("Warnings"));
    out.push_str(":\n");
    if warnings.is_empty() {
        out.push_str("  ");
        out.push_str(&gettextrs::gettext("(none)"));
        out.push('\n');
    }
    for warning in warnings {
        out.push_str("  ");
        out.push_str(&warning.cause);
        out.push_str(". ");
        out.push_str(&warning.remedy);
        out.push('\n');
    }

    out
}

/// Text model, translation, voice and speaker identification providers Myna
/// knows by name; any other snap is not reported.
fn is_provider(name: &str) -> bool {
    myna_graphs::text::CURATED
        .iter()
        .chain(&myna_core::voice_wire::CURATED)
        .chain(&myna_core::diarization::CURATED)
        .any(|known| *known == name)
}

/// What a model says it does, for the report: `word timings yes, vocabulary
/// no`. "not reported" is a model older than the field, never a no.
fn features_summary(speech: &SpeechFeatures) -> String {
    if !speech.answered {
        return gettextrs::gettext("did not answer");
    }
    let yes_no = |yes: bool| {
        if yes {
            gettextrs::gettext("yes")
        } else {
            gettextrs::gettext("no")
        }
    };
    let timings = match speech.timestamps {
        Some(timed) => yes_no(timed),
        None => gettextrs::gettext("not reported"),
    };
    format!(
        "{} {timings}, {} {}",
        gettextrs::gettext("word timings"),
        gettextrs::gettext("vocabulary"),
        yes_no(speech.keywords)
    )
}

/// One frequency class: what one loaded core reached against what the
/// silicon and the policy allow. The probe number is the fact; the two
/// ceilings say which layer is in the way when it is low.
fn clock_summary(class: &ClockClass) -> String {
    let achieved = class
        .achieved_khz
        .map_or_else(|| gettextrs::gettext("not probed"), ghz);
    let mut summary = format!(
        "cpu{} {} {} {} {}",
        class.cpu,
        gettextrs::gettext("reached"),
        achieved,
        gettextrs::gettext("of"),
        ghz(class.hardware_max_khz),
    );
    if class.policy_max_khz < class.hardware_max_khz {
        // The knob is named here, in the report, not in the warning.
        let _written = write!(
            summary,
            " ({} {}, scaling_max_freq)",
            gettextrs::gettext("policy allows"),
            ghz(class.policy_max_khz)
        );
    }
    let _written = write!(
        summary,
        ", {} {}",
        class.cores,
        gettextrs::gettext("cores in this class")
    );
    summary
}

fn power_summary(power: &crate::performance::PowerFacts) -> Option<String> {
    let mains = if power.on_mains? {
        gettextrs::gettext("mains")
    } else {
        gettextrs::gettext("battery")
    };
    Some(match &power.battery_status {
        Some(status) => format!(
            "{mains}, {} {}",
            gettextrs::gettext("battery"),
            status.to_lowercase()
        ),
        None => mains,
    })
}

/// Separates a field's label from its value until [`align_fields`] pads it.
/// A control character, so no translated label can contain it.
const FIELD_SEPARATOR: char = '\u{1f}';

fn field(out: &mut String, label: &str, value: &str) {
    let _written = writeln!(out, "    {label}{FIELD_SEPARATOR}{value}");
}

/// Pads every field label to the widest one, so the values form one column
/// whatever the translation's label lengths. Also returns each line's
/// continuation column (see [`DiagnosticReport::continuation_columns`]).
fn align_fields(body: &str) -> (String, Vec<usize>) {
    let width = body
        .lines()
        .filter_map(|line| line.split_once(FIELD_SEPARATOR))
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::with_capacity(body.len());
    let mut hanging = Vec::new();
    for line in body.lines() {
        if let Some((label, value)) = line.split_once(FIELD_SEPARATOR) {
            let _written = write!(out, "{label:<width$} {value}");
            hanging.push(width + 1);
        } else {
            out.push_str(line);
            hanging.push(line.chars().take_while(|c| *c == ' ').count());
        }
        out.push('\n');
    }
    (out, hanging)
}

/// Always printed when the daemon is up: a confirmed zero is the fact worth
/// having during a bug hunt.
fn drops_summary(drops: AudioDrops) -> String {
    format!(
        "{} {}",
        drops.not_active,
        gettextrs::gettext("chunks dropped this session")
    )
}

/// The last dictation's levels, so a report tells a broken microphone from a
/// noisy room without a recording.
fn input_summary(input: InputReport) -> String {
    let InputReport::Levels(levels) = input else {
        return gettextrs::gettext("no dictation yet");
    };
    let speech = match levels.speech_db {
        Some(db) => format!("{} {db} dBFS", gettextrs::gettext("speech")),
        None => gettextrs::gettext("no speech heard"),
    };
    let snr = levels
        .snr_db
        .map(|db| format!(", SNR {db} dB"))
        .unwrap_or_default();
    format!(
        "{} {} dBFS, {} {} dBFS, {speech}{snr}",
        gettextrs::gettext("offset"),
        levels.offset_db,
        gettextrs::gettext("floor"),
        levels.floor_db,
    )
}

fn component_label(purpose: Purpose) -> String {
    match purpose {
        Purpose::TextInput => gettextrs::gettext("Input method"),
        Purpose::StatusSurface => gettextrs::gettext("Indicator host"),
    }
}

fn component_summary(purpose: Purpose, status: ComponentStatus) -> String {
    match status {
        ComponentStatus::Active => gettextrs::gettext("active"),
        ComponentStatus::ActiveAfterRelogin => {
            gettextrs::gettext("set up, starts at the next login")
        }
        ComponentStatus::Inactive => gettextrs::gettext("not running"),
        ComponentStatus::NeedsRelogin => gettextrs::gettext("not set up"),
        ComponentStatus::Blocked(Blocker::TurnedOff) => gettextrs::gettext("turned off"),
        ComponentStatus::Blocked(Blocker::Locked) => {
            gettextrs::gettext("locked by the administrator")
        }
        ComponentStatus::Blocked(Blocker::Shadowed) => gettextrs::gettext("hidden by another copy"),
        ComponentStatus::Blocked(Blocker::Incompatible) => match purpose {
            Purpose::TextInput => gettextrs::gettext("another input method is in use"),
            Purpose::StatusSurface => gettextrs::gettext("not supported on this desktop"),
        },
        ComponentStatus::Failed => gettextrs::gettext("failed"),
        ComponentStatus::Unavailable => gettextrs::gettext("not installed"),
    }
}

/// `<state>, <copy>`, plus gnome-shell's error when it has one. The copy is
/// a classification, never the path.
fn extension_summary(report: &ExtensionReport) -> String {
    match report {
        ExtensionReport::NoShell => gettextrs::gettext("gnome-shell did not answer"),
        ExtensionReport::NotInstalled => gettextrs::gettext("not installed"),
        ExtensionReport::SinceLogin {
            at_next_login: true,
        } => gettextrs::gettext("installed since login, starts at the next one"),
        ExtensionReport::SinceLogin {
            at_next_login: false,
        } => gettextrs::gettext("installed since login, not enabled"),
        ExtensionReport::Known {
            state,
            copy,
            version,
            superseded,
            error,
        } => {
            let copy = match copy {
                ExtensionCopy::MynaConfigPackage => gettextrs::gettext("myna-config package"),
                ExtensionCopy::UbuntuPackage => gettextrs::gettext("Ubuntu package"),
                ExtensionCopy::DevelopmentOverride => gettextrs::gettext("development override"),
                ExtensionCopy::UserCopy => gettextrs::gettext("user copy"),
                ExtensionCopy::OtherSystemCopy => gettextrs::gettext("other system copy"),
            };
            let mut summary = format!("{state}, {copy}");
            if let Some(version) = version {
                // TRANSLATORS: {version} is the extension's version number.
                let frame = gettextrs::gettext("version {version}");
                summary.push_str(", ");
                summary.push_str(&frame.replace("{version}", version));
            }
            if *superseded {
                summary.push_str(", ");
                summary.push_str(&gettextrs::gettext("replaced at the next login"));
            }
            if let Some(error) = error {
                let _written = write!(summary, " ({})", redact_text(error));
            }
            summary
        }
    }
}

/// `<headline> (<detail>), <local time>`, or "none". Both come from the
/// daemon, so both are redacted like any other outside value.
fn last_error_summary(last: Option<&LastError>) -> String {
    let Some(last) = last else {
        return gettextrs::gettext("none");
    };
    let mut summary = redact_text(&last.headline);
    if !last.detail.is_empty() {
        let _written = write!(summary, " ({})", redact_text(&last.detail));
    }
    if !last.at.is_empty() {
        let _written = write!(summary, ", {}", last.at);
    }
    summary
}

fn memory_summary(memory: ProcessMemory) -> String {
    format!(
        "{} now, {} peak (pid {})",
        bytes(memory.resident),
        bytes(memory.peak),
        memory.pid
    )
}

/// Redact a value from outside this crate: write the user's home as `~`,
/// their login name in a path as `[user]`, and scrub `key=value` pairs whose
/// key looks sensitive. Everything else
/// stays, since an error is useless without its words; no source that
/// reaches here carries dictated text.
pub fn redact_text(value: &str) -> String {
    let scrubbed = scrub_secret_assignments(value);
    scrub_paths(&scrubbed)
}

/// The user's login name where it is a path component (`/media/alice/usb`)
/// becomes `[user]`. Run after [`scrub_home`], which keeps the home's own
/// `~`.
fn scrub_user(value: &str, user: &str) -> String {
    if user.is_empty() {
        return value.to_owned();
    }
    let component = format!("/{user}");
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0;
    while let Some(relative) = value.get(cursor..).and_then(|rest| rest.find(&component)) {
        let start = cursor + relative;
        let end = start + component.len();
        out.push_str(value.get(cursor..start).unwrap_or_default());
        let after = value.get(end..).and_then(|s| s.chars().next());
        if after.is_some_and(is_name_char) {
            out.push_str(&component);
        } else {
            out.push_str("/[user]");
        }
        cursor = end;
    }
    out.push_str(value.get(cursor..).unwrap_or_default());
    out
}

/// Keep every path, since `/sys/bus/usb/devices` is the diagnosis, but write
/// the user's home directory as `~` and their login name as `[user]`.
fn scrub_paths(value: &str) -> String {
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static USER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let homeless = scrub_home(
        value,
        HOME.get_or_init(|| gio::glib::home_dir().to_string_lossy().into_owned()),
    );
    scrub_user(
        &homeless,
        USER.get_or_init(|| gio::glib::user_name().to_string_lossy().into_owned()),
    )
}

fn scrub_home(value: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0;
    while let Some(relative) = value.get(cursor..).and_then(|rest| rest.find(home)) {
        let start = cursor + relative;
        let end = start + home.len();
        let before = value.get(..start).and_then(|s| s.chars().next_back());
        let after = value.get(end..).and_then(|s| s.chars().next());
        out.push_str(value.get(cursor..start).unwrap_or_default());
        let inside_a_longer_path =
            before.is_some_and(|character| is_name_char(character) || character == '/');
        if inside_a_longer_path || after.is_some_and(is_name_char) {
            out.push_str(home);
        } else {
            out.push('~');
        }
        cursor = end;
    }
    out.push_str(value.get(cursor..).unwrap_or_default());
    out
}

fn is_name_char(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '-' | '.')
}

fn scrub_secret_assignments(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for token in value.split_inclusive(char::is_whitespace) {
        let (word, trailing) = split_trailing_whitespace(token);
        if let Some(eq) = word.find('=') {
            let (key, rest) = word.split_at(eq);
            let key_lower = key.trim_start_matches('-').to_ascii_lowercase();
            if SENSITIVE_KEY_SUBSTRINGS
                .iter()
                .any(|needle| key_lower.contains(needle))
            {
                out.push_str(key);
                out.push('=');
                out.push_str(PLACEHOLDER_REDACTED);
                out.push_str(trailing);
                // Skip the value; move on.
                let _ = rest;
                continue;
            }
        }
        out.push_str(token);
    }
    out
}

fn split_trailing_whitespace(token: &str) -> (&str, &str) {
    let trimmed = token.trim_end_matches(|c: char| c.is_whitespace());
    (trimmed, token.get(trimmed.len()..).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The channel this build installs from, which the fixtures follow.
    const ON: &str = crate::snap_install::INSTALL_CHANNEL;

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
            installed_snaps: vec![InstalledSnap {
                name: "myna".into(),
                version: "0.1.0".into(),
                ..InstalledSnap::default()
            }],
            backends: vec![BackendDiagnostic {
                snap_name: "myna-parakeet".into(),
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
        use crate::platform::ComponentFact;
        let input = |status| DiagnosticInput {
            inventory_complete: true,
            installed_snaps: vec![InstalledSnap {
                name: "myna".into(),
                version: "0.1.0".into(),
                ..InstalledSnap::default()
            }],
            backends: vec![BackendDiagnostic {
                snap_name: "myna-parakeet".into(),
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
            (ComponentStatus::Inactive, "IBus is not set up"),
            (ComponentStatus::NeedsRelogin, "IBus is not set up"),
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
        use crate::platform::ComponentFact;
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
            installed_snaps: vec![InstalledSnap {
                name: "myna".into(),
                version: "0.1.0".into(),
                ..InstalledSnap::default()
            }],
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
                snap_name: "myna-parakeet".into(),
                version: "0.1.0".into(),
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
                ..BackendDiagnostic::default()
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
            installed_snaps: vec![InstalledSnap {
                name: "myna".into(),
                version: "0.1.0".into(),
                ..InstalledSnap::default()
            }],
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
            }),
            ..DiagnosticInput::default()
        }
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

    fn snap(name: &str, version: &str, revision: &str, channel: &str) -> InstalledSnap {
        InstalledSnap {
            name: name.into(),
            version: version.into(),
            revision: revision.into(),
            channel: channel.into(),
        }
    }

    fn parakeet(features: Option<SpeechFeatures>) -> DiagnosticInput {
        let mut input = running_daemon(None);
        input.installed_snaps = vec![
            snap("myna", "0.3.4", "120", ON),
            snap("myna-parakeet", "0.3.2", "30", ON),
        ];
        input.backends = vec![BackendDiagnostic {
            snap_name: "myna-parakeet".into(),
            version: "0.3.2".into(),
            revision: "30".into(),
            channel: ON.into(),
            connection: DiagnosticConnection::Connected,
            used_for_dictation: true,
            engine: Some("cpu".into()),
            ..BackendDiagnostic::default()
        }];
        input.daemon_report.as_mut().unwrap().features = Some(Features {
            speech: features.into_iter().collect(),
            diarization: true,
        });
        input
    }

    fn says(timestamps: Option<bool>, keywords: bool) -> SpeechFeatures {
        SpeechFeatures {
            snap: "myna-parakeet".into(),
            answered: true,
            version: Some("0.3.2".into()),
            timestamps,
            keywords,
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
            .installed_snaps
            .push(snap("myna-text", "0.3.3", "7", ON));
        input
            .installed_snaps
            .push(snap("myna-diarization", "0.1", "x2", ""));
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
    /// one snapd lists: the report says which serves.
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
            .installed_snaps
            .push(snap("myna-diarization", "0.1", "x2", ""));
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
        graph.model.snap = Some("myna-parakeet".into());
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
            detail: format!("{home}/x token=abc"),
            at: String::new(),
        }));
        input.problems = vec![format!("Installed snaps: {home}/y token=abc")];
        input.daemon_report.as_mut().unwrap().backend_warning = Some(format!("{home}/z token=abc"));
        input.backends = vec![BackendDiagnostic {
            snap_name: "myna-parakeet".into(),
            problems: vec![format!("Model status: {home}/w token=abc")],
            ..BackendDiagnostic::default()
        }];
        let text = present_diagnostics(input).copy_text();
        assert!(!text.contains(&format!("{home}/")), "{text}");
        assert!(!text.contains("abc"), "{text}");
    }

    /// What a model, the daemon or a backend's services say about
    /// themselves is outside text too, however it is worded.
    #[test]
    fn what_components_say_of_themselves_is_redacted() {
        let home = gio::glib::home_dir().display().to_string();
        let user = gio::glib::user_name().to_string_lossy().into_owned();
        let hostile = |what: &str| format!("{what} {home}/m /media/{user}/usb token=abc");
        let mut input = running_daemon(Some(LastError {
            headline: hostile("headline"),
            detail: String::new(),
            at: String::new(),
        }));
        input.backends = vec![BackendDiagnostic {
            snap_name: "myna-parakeet".into(),
            version: "0.3.2".into(),
            connection: DiagnosticConnection::Connected,
            engine: Some(hostile("engine")),
            model: Some(hostile("model")),
            services: vec![hostile("service")],
            ..BackendDiagnostic::default()
        }];
        input.daemon_report.as_mut().unwrap().features = Some(Features {
            speech: vec![SpeechFeatures {
                snap: "myna-parakeet".into(),
                answered: true,
                version: Some(hostile("running")),
                ..SpeechFeatures::default()
            }],
            diarization: false,
        });
        let text = present_diagnostics(input).copy_text();
        for what in ["headline", "engine", "model", "service", "running"] {
            assert!(text.contains(what), "{what} missing from {text}");
        }
        assert!(!text.contains(&format!("{home}/")), "{text}");
        assert!(!text.contains(&format!("/{user}/")), "{text}");
        assert!(!text.contains("abc"), "{text}");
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
            .installed_snaps
            .push(snap("myna-diarization", "0.1", "3", ON));
        input
            .installed_snaps
            .push(snap("myna-whisper", "0.3.2", "40", ON));
        input.backends.push(BackendDiagnostic {
            snap_name: "myna-whisper".into(),
            version: "0.3.2".into(),
            revision: "40".into(),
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
    /// whatever the setups; one snapd lists as connected is not. A model
    /// not connected is named only where a setup names it (above).
    #[test]
    fn an_unconnected_provider_is_named_and_a_connected_one_is_not() {
        let mut input = parakeet(Some(says(Some(true), true)));
        input
            .installed_snaps
            .push(snap("myna-text", "0.3.3", "7", ON));
        input
            .installed_snaps
            .push(snap("myna-diarization", "0.1", "3", ON));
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

    /// Settings names the channel its deb installs Myna's snaps from, the
    /// one a mismatch below is judged against.
    #[test]
    fn the_report_names_the_channel_settings_installs_from() {
        let text = present_diagnostics(DiagnosticInput::default()).copy_text();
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

    /// A Myna snap following another channel is another build than this
    /// Settings was made with: one warning names each, with its channel.
    #[test]
    fn mynas_snaps_on_another_channel_are_named_with_it() {
        let mut input = parakeet(Some(says(Some(true), true)));
        input.installed_snaps[0].channel = elsewhere().into();
        input.installed_snaps[1].channel = "latest/edge/other".into();
        input
            .installed_snaps
            .push(snap("myna-text", "0.3.3", "7", elsewhere()));
        input
            .installed_snaps
            .push(snap("myna-diarization", "0.1", "x2", ""));
        input
            .installed_snaps
            .push(snap("firefox", "140", "9", "latest/beta"));
        input
            .installed_snaps
            .push(snap("myna-whisper", "0.3.3", "40", ON));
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
    fn one_snap_on_another_channel_is_named_alone() {
        let mut input = parakeet(Some(says(Some(true), true)));
        input.installed_snaps[1].channel = elsewhere().into();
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

    /// Installed from a file, a snap follows no channel: it is no drift.
    #[test]
    fn snaps_on_the_channel_or_on_none_are_not_named() {
        let mut input = parakeet(Some(says(Some(true), true)));
        input.installed_snaps[1].channel = String::new();
        let report = present_diagnostics(input);
        assert!(report.warnings().is_empty(), "{:?}", report.warnings());
    }
}
