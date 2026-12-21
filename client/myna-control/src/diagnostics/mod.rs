//! Pure presenter for the About/Diagnostics page and the refresh budgets.
//!
//! GTK-independent so it can be exercised headlessly. The report is built from
//! facts this crate produces itself - machine shape, process memory, engine and
//! model names, versions - plus error text from outside: the daemon's last
//! error detail, gnome-shell's extension error and each backend surface's
//! failure. None of those sources carries audio or dictated text, so the
//! privacy contract holds by construction; error text only goes through
//! [`redact_text`] for secrets and the user's home directory.

mod redact;
mod render;
#[cfg(test)]
mod tests;
mod warnings;

use std::fmt::Write as _;
use std::time::Duration;

use crate::runtime::{ComponentBuild, RuntimeKind};

use myna_platform::components::{ComponentStatus, Purpose};

use crate::machine::{DaemonReport, InputReport, MachineFacts, ProcessMemory, SystemFacts};
use crate::onboarding::ExtensionReport;
use crate::performance::PerformanceFacts;

pub use self::redact::redact_text;
use self::render::{align_fields, render_body};
use self::warnings::{classify_onboarding, drift_warnings, input_warnings, performance_warnings};

/// One component's status, as Diagnostics reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentFact {
    pub purpose: Purpose,
    pub status: ComponentStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopDiagnostics {
    pub shell: Option<String>,
    pub extension: Option<ExtensionReport>,
    pub components: Vec<ComponentFact>,
}

/// Maximum subprocess budget allowed for one backend discovery/diagnostics
/// refresh path.
pub const BACKEND_REFRESH_PROCESS_BUDGET: usize = 9;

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

impl From<&InstalledSnap> for ComponentBuild {
    fn from(snap: &InstalledSnap) -> Self {
        Self {
            name: snap.name.clone(),
            packaging: RuntimeKind::Snap,
            version: snap.version.clone(),
            detail: (!snap.revision.is_empty()).then(|| format!("rev {}", snap.revision)),
            channel: (!snap.channel.is_empty()).then(|| snap.channel.clone()),
        }
    }
}

impl InstalledSnap {
    /// What a bug report needs to name the build: `0.3.2 (rev 30,
    /// latest/stable)`.
    pub fn build(&self) -> String {
        build(&self.version, &self.revision, &self.channel)
    }
}

/// `version (rev N, channel)`, leaving out what is unknown.
pub(super) fn build(version: &str, revision: &str, channel: &str) -> String {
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
                    model: myna_graphs::graphs::model_provider(
                        graph.model.provider.clone(),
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
    pub installed: Vec<ComponentBuild>,
    /// The packaging the builds come from; `None` when not read.
    pub runtime: Option<RuntimeKind>,
    /// Settings and the daemon update apart, so both builds are named.
    pub version_skew: bool,
    pub system: Option<SystemFacts>,
    pub machine: Option<MachineFacts>,
    pub daemon: Option<ProcessMemory>,
    /// What the running daemon publishes; `None` when it is not reachable.
    pub daemon_report: Option<DaemonReport>,
    /// Which copy of the shell extension runs; `None` when not read.
    pub extension: Option<ExtensionReport>,
    /// The desktop's other pieces, where it has no extension to report on.
    pub desktop: Vec<ComponentFact>,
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
