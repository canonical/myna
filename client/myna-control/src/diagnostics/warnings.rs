use myna_graphs::features::{Features, SpeechFeatures};
use myna_platform::components::{ComponentStatus, Purpose};

use crate::machine::InputLevels;
use crate::onboarding::input_method_holds;
use crate::performance::{
    ClockVerdict, PerformanceFacts, PressureWarning, assess_clock, assess_pressure,
};
use crate::runtime::ComponentBuild;

use super::render::is_provider;
use super::{
    BackendDiagnostic, DiagnosticConnection, DiagnosticInput, OnboardingState, Warning, redact_text,
};

const OFFSET_WARNING_DB: i32 = -40;

/// Below this SNR the models start losing words; the daemon warns at the
/// same point (`MIN_SNR_DB` in myna-desktop's controller).
const SNR_WARNING_DB: i32 = 10;

pub(super) fn input_warnings(levels: InputLevels) -> Vec<Warning> {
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

/// The desktop cannot start Myna at login, as the daemon reports it. It
/// says so whatever the desktop: the portal answered the request with no
/// Background backend behind it.
pub(super) fn autostart_warning(input: &DiagnosticInput) -> Option<Warning> {
    input
        .daemon_report
        .as_ref()
        .filter(|report| report.autostart_unavailable)?;
    Some(Warning {
        cause: gettextrs::gettext("Myna will not start when you log in"),
        remedy: gettextrs::gettext(
            "Install xdg-desktop-portal-xapp, then start Myna again. Until then the first key press starts it.",
        ),
    })
}

/// What each connected model says it does, from the daemon; `None` when the
/// daemon is not running or predates `Features`.
pub(super) fn features(input: &DiagnosticInput) -> Option<&Features> {
    input.daemon_report.as_ref()?.features.as_ref()
}

pub(super) fn speech_features<'a>(
    features: &'a Features,
    backend: &BackendDiagnostic,
) -> Option<&'a SpeechFeatures> {
    features
        .speech
        .iter()
        .find(|speech| speech.provider == backend.provider)
}

/// A component that lacks what a setup needs of it, named with what stops
/// working. Judged on what each says it does, never on version strings: a
/// store model runs another version than the daemon by design. A model that
/// did not answer, or a daemon that does not say, claims nothing.
pub(super) fn drift_warnings(input: &DiagnosticInput) -> Vec<Warning> {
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
            backend.provider,
            ComponentBuild {
                channel: None,
                ..backend.build.clone()
            }
            .build()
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
        .installed
        .iter()
        .find(|provider| myna_core::diarization::CURATED.contains(&provider.name.as_str()));
    let diarizer_installed = diarizer.is_some();
    // Unconnected is already named by `unconnected_warnings`.
    let diarizer_connected = diarizer.is_some_and(|provider| {
        input
            .feeding
            .as_ref()
            .is_none_or(|feeding| feeding.contains(&provider.name))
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

/// Myna's providers that follow another channel than the one this Settings
/// installs from, so another build than it was made with: one warning
/// naming each. One installed from a file follows none and is not named.
pub(super) fn channel_warning(input: &DiagnosticInput) -> Option<Warning> {
    let channel = input.update_channel.as_deref()?;
    let elsewhere: Vec<String> = input
        .installed
        .iter()
        .filter(|provider| {
            provider.name == "myna"
                || myna_core::language::ModelFamily::from_id(&provider.name).is_some()
                || is_provider(&provider.name)
        })
        .filter_map(|provider| {
            let followed = provider
                .channel
                .as_deref()
                .filter(|followed| !followed.is_empty())?;
            (followed != channel).then(|| format!("{} ({})", provider.name, redact_text(followed)))
        })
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
/// Myna, and a speech model a setup names. the runtime's word, not the daemon's,
/// so a component it never saw is named too. Nothing when the runtime was not read.
pub(super) fn unconnected_warnings(input: &DiagnosticInput) -> Vec<Warning> {
    let Some(feeding) = &input.feeding else {
        return Vec::new();
    };
    let cause = |name: &str, provider: Option<&ComponentBuild>| {
        let build = provider.map_or(String::new(), |provider| {
            ComponentBuild {
                channel: None,
                ..provider.clone()
            }
            .build()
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
            .any(|setup| setup.model.as_deref() == Some(&backend.provider));
        if named && !feeding.contains(&backend.provider) {
            let provider = input
                .installed
                .iter()
                .find(|provider| provider.name == backend.provider);
            warnings.push(Warning {
                cause: cause(&backend.provider, provider),
                remedy: gettextrs::gettext(
                    "Setups that use it cannot run. Choose it again in a setup's speech model to connect it.",
                ),
            });
        }
    }
    for provider in &input.installed {
        if !is_provider(&provider.name) || feeding.contains(&provider.name) {
            continue;
        }
        let remedy = if myna_core::diarization::CURATED.contains(&provider.name.as_str()) {
            gettextrs::gettext(
                "Setups that label speakers leave them unlabelled until it is connected to Myna.",
            )
        } else {
            gettextrs::gettext("What it provides is not offered until it is connected to Myna.")
        };
        warnings.push(Warning {
            cause: cause(&provider.name, Some(provider)),
            remedy,
        });
    }
    warnings
}

pub(super) fn performance_warnings(facts: &PerformanceFacts) -> Vec<Warning> {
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
pub(super) fn percent(hundredths: u32) -> String {
    format!("{}.{:02}%", hundredths / 100, hundredths % 100)
}

pub(super) fn ghz(khz: u64) -> String {
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "CPU frequency kHz to f64 GHz display"
    )]
    let ghz = khz as f64 / 1_000_000.0;
    format!("{ghz:.2} GHz")
}

pub(super) fn classify_onboarding(input: &DiagnosticInput) -> OnboardingState {
    if !input.inventory_complete || !input.problems.is_empty() {
        return OnboardingState::Unavailable;
    }
    let has_myna = input
        .installed
        .iter()
        .any(|provider| provider.name == "myna");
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
pub(super) fn input_method_held(input: &DiagnosticInput) -> Option<ComponentStatus> {
    input
        .desktop
        .iter()
        .find(|fact| fact.purpose == Purpose::TextInput && input_method_holds(fact.status))
        .map(|fact| fact.status)
}
