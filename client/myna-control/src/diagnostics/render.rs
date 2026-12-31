use std::fmt::Write as _;

use myna_graphs::features::SpeechFeatures;
use myna_platform::components::{Blocker, ComponentStatus, Purpose};

use crate::machine::{AudioDrops, InputReport, LastError, ProcessMemory, bytes};
use crate::onboarding::{ExtensionCopy, ExtensionReport};
use crate::performance::ClockClass;
use crate::runtime::{ComponentBuild, RuntimeKind};

use super::warnings::{features, ghz, input_method_held, percent, speech_features};
use super::{
    DiagnosticConnection, DiagnosticInput, OnboardingState, Warning, diagnostic_connection_label,
    onboarding_state_label, redact_text,
};

pub(super) fn render_body(
    input: &DiagnosticInput,
    onboarding: OnboardingState,
    warnings: &[Warning],
) -> String {
    let mut out = String::new();
    render_header(&mut out, input, onboarding);
    render_machine(&mut out, input);
    render_performance(&mut out, input);
    render_daemon(&mut out, input);
    render_models(&mut out, input);
    render_providers(&mut out, input);
    render_problems_and_warnings(&mut out, input, onboarding, warnings);
    out
}

fn render_header(out: &mut String, input: &DiagnosticInput, onboarding: OnboardingState) {
    out.push_str(&gettextrs::gettext("Myna Settings"));
    out.push(' ');
    out.push_str(env!("MYNA_VERSION"));
    out.push('\n');
    if let (Some(RuntimeKind::Snap), Some(channel)) = (input.runtime, &input.update_channel) {
        field(out, &gettextrs::gettext("Snap channel"), channel);
    }
    out.push_str(&gettextrs::gettext("Onboarding"));
    out.push_str(": ");
    out.push_str(&onboarding_state_label(onboarding));
    out.push('\n');

    if let Some(system) = &input.system {
        out.push('\n');
        out.push_str(&gettextrs::gettext("System"));
        out.push_str(":\n");
        field(
            out,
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
        field(out, &gettextrs::gettext("Desktop"), &desktop);
        if !system.languages.is_empty() {
            field(
                out,
                &gettextrs::gettext("Languages"),
                &system.languages.join(", "),
            );
        }
    }
}

fn render_machine(out: &mut String, input: &DiagnosticInput) {
    out.push('\n');
    out.push_str(&gettextrs::gettext("Machine"));
    out.push_str(":\n");
    match &input.machine {
        Some(machine) => {
            field(out, &gettextrs::gettext("CPU"), &machine.cpu);
            field(out, &gettextrs::gettext("Memory"), &machine.memory);
            if machine.gpus.is_empty() {
                field(out, &gettextrs::gettext("GPU"), &gettextrs::gettext("none"));
            }
            for gpu in &machine.gpus {
                field(out, &gettextrs::gettext("GPU"), gpu);
            }
        }
        None => field(
            out,
            &gettextrs::gettext("CPU"),
            &gettextrs::gettext("(no model answered show-machine)"),
        ),
    }
}

fn render_performance(out: &mut String, input: &DiagnosticInput) {
    out.push('\n');
    out.push_str(&gettextrs::gettext("Performance"));
    out.push_str(":\n");
    match &input.performance {
        Some(facts) => {
            if facts.clock.classes.is_empty() {
                field(
                    out,
                    &gettextrs::gettext("Clock"),
                    &gettextrs::gettext("(no cpufreq information)"),
                );
            }
            for class in &facts.clock.classes {
                field(out, &gettextrs::gettext("Clock"), &clock_summary(class));
            }
            if let Some(profile) = &facts.clock.power.platform_profile {
                field(out, &gettextrs::gettext("Profile"), profile);
            }
            if let Some(power) = power_summary(&facts.clock.power) {
                field(out, &gettextrs::gettext("Power"), &power);
            }
            if let Some(pressure) = facts.pressure {
                field(
                    out,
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
            out,
            &gettextrs::gettext("Clock"),
            &gettextrs::gettext("(not measured yet)"),
        ),
    }
}

fn render_daemon(out: &mut String, input: &DiagnosticInput) {
    out.push('\n');
    out.push_str(&gettextrs::gettext("Daemon"));
    out.push_str(":\n");
    let myna = input
        .installed
        .iter()
        .find(|provider| provider.name == "myna");
    // Where Settings and the daemon update apart, the daemon's build is its
    // own line; where they are one package, the header names both.
    if input.version_skew {
        field(
            out,
            &gettextrs::gettext("Version"),
            &myna.map_or_else(
                || gettextrs::gettext("not installed"),
                ComponentBuild::build,
            ),
        );
    }
    let installed = !input.version_skew || myna.is_some();
    // A daemon in another sandbox (the Flatpak's own) is not in this one's
    // /proc, so no memory is known for it; one that answers on the bus runs.
    let memory = input.daemon.filter(|_| installed);
    if memory.is_some() || (installed && input.daemon_report.is_some()) {
        if let Some(memory) = memory {
            field(out, &gettextrs::gettext("Memory"), &memory_summary(memory));
        }
        let report = input.daemon_report.clone().unwrap_or_default();
        if let Some(drops) = report.drops {
            field(out, &gettextrs::gettext("Audio"), &drops_summary(drops));
        }
        if let Some(input) = report.input {
            field(out, &gettextrs::gettext("Input"), &input_summary(input));
        }
        field(
            out,
            &gettextrs::gettext("Last error"),
            &last_error_summary(report.last_error.as_ref()),
        );
    } else if installed {
        field(
            out,
            &gettextrs::gettext("Process"),
            &gettextrs::gettext("not running"),
        );
    }
    if let Some(extension) = &input.extension {
        field(
            out,
            &gettextrs::gettext("Shell extension"),
            &extension_summary(extension),
        );
    }
    for fact in &input.desktop {
        field(
            out,
            &component_label(fact.purpose),
            &component_summary(fact.purpose, fact.status),
        );
    }
}

fn render_models(out: &mut String, input: &DiagnosticInput) {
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
        out.push_str(&backend.provider);
        let installed = backend.build.build();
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
            out,
            &gettextrs::gettext("Engine"),
            &backend
                .engine
                .as_deref()
                .map_or_else(|| gettextrs::gettext("none selected"), redact_text),
        );
        if let Some(model) = &backend.model {
            field(out, &gettextrs::gettext("Model"), &redact_text(model));
        }
        let speech = features(input).and_then(|features| speech_features(features, backend));
        if let Some(running) = speech
            .and_then(|speech| speech.version.as_deref())
            .filter(|running| *running != backend.build.version)
        {
            field(out, &gettextrs::gettext("Running"), &redact_text(running));
        }
        if let Some(speech) = speech {
            field(
                out,
                &gettextrs::gettext("Features"),
                &features_summary(speech),
            );
        }
        if !backend.services.is_empty() {
            field(
                out,
                &gettextrs::gettext("Services"),
                &redact_text(&backend.services.join(", ")),
            );
        }
        if let Some(memory) = backend.memory {
            field(out, &gettextrs::gettext("Memory"), &memory_summary(memory));
        }
    }
}

fn render_providers(out: &mut String, input: &DiagnosticInput) {
    out.push('\n');
    out.push_str(&gettextrs::gettext("Providers"));
    out.push_str(":\n");
    let providers: Vec<&ComponentBuild> = input
        .installed
        .iter()
        .filter(|provider| is_provider(&provider.name))
        .collect();
    if providers.is_empty() {
        out.push_str("  ");
        out.push_str(&gettextrs::gettext("(none installed)"));
        out.push('\n');
    }
    for provider in providers {
        let _written = write!(out, "  {} {}", provider.name, provider.build());
        if input
            .feeding
            .as_ref()
            .is_some_and(|feeding| !feeding.contains(&provider.name))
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
            out,
            &gettextrs::gettext("Speaker identification"),
            &if features.diarization {
                gettextrs::gettext("connected")
            } else if input
                .installed
                .iter()
                .any(|provider| myna_core::diarization::CURATED.contains(&provider.name.as_str()))
            {
                gettextrs::gettext("not running")
            } else {
                gettextrs::gettext("not connected")
            },
        );
    }
}

fn render_problems_and_warnings(
    out: &mut String,
    input: &DiagnosticInput,
    onboarding: OnboardingState,
    warnings: &[Warning],
) {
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
            "Another input method is in use, and Dictation types through IBus or Fcitx 5. Choose one of them in the system settings.",
        ),
        ComponentStatus::Active
        | ComponentStatus::ActiveAfterRelogin
        | ComponentStatus::Inactive
        | ComponentStatus::NeedsRelogin
        | ComponentStatus::Failed => {
            gettextrs::gettext("The input method is not set up, so Myna cannot type. Set up Dictation to turn it on.")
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
}

/// Text model, translation, voice and speaker identification providers Myna
/// knows by name; any other provider is not reported.
pub(super) fn is_provider(name: &str) -> bool {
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
pub(super) fn align_fields(body: &str) -> (String, Vec<usize>) {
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
