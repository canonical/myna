//! Capture lifecycle state machine and user-facing fault messages, kept free
//! of `PipeWire` and wall-clock I/O so they can be driven directly from tests.

use std::time::{Duration, Instant};

use myna_core::CaptureError;

use super::continuity::Loss;
use crate::backend::TargetKind;

/// Deadline for each phase: the daemon answering discovery, the first audio
/// after connecting, and the next audio while capturing. A daemon without a
/// session manager accepts `stream.connect` and even negotiates the stream to
/// `Paused` while nothing links it (2026-07-21 hardware finding), so only
/// delivered audio proves the capture works. Silent PCM is delivery; this is
/// never a voice-activity timeout. Healthy graphs deliver every quantum
/// (tens of milliseconds); 3 s is headroom.
pub(super) const SILENCE_TIMEOUT: Duration = Duration::from_secs(3);

/// Where capture is in its lifecycle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Phase {
    /// Waiting for the daemon to answer the registry roundtrip.
    Discovering,
    /// Stream connected, no audio delivered yet.
    Linking,
    /// Audio has been delivered.
    Capturing,
}

/// Why the capture loop quit.
#[derive(Debug, PartialEq)]
pub(super) enum Ending {
    Clean,
    Fault(CaptureError),
}

impl Ending {
    pub(super) fn into_fault(self) -> Option<CaptureError> {
        match self {
            Ending::Clean => None,
            Ending::Fault(err) => Some(err),
        }
    }
}

/// The lifecycle decisions, kept free of `PipeWire` and the wall clock so they
/// can be driven from tests. The loop's poll timer asks [`Supervisor::tick`]
/// whether to quit.
pub(super) struct Supervisor {
    pub(super) phase: Phase,
    /// The graph accepted the stream (`Paused`/`Streaming`); a device may
    /// still be resuming, so this is not proof of flow.
    wired: bool,
    deadline: Option<Instant>,
    target: Option<String>,
}

impl Supervisor {
    pub(super) fn new(now: Instant, target: Option<String>) -> Self {
        Self {
            phase: Phase::Discovering,
            wired: false,
            deadline: Some(now + SILENCE_TIMEOUT),
            target,
        }
    }

    pub(super) fn linking(&mut self, now: Instant) {
        self.phase = Phase::Linking;
        self.deadline = Some(now + SILENCE_TIMEOUT);
    }

    pub(super) fn wired(&mut self) {
        self.wired = true;
    }

    /// A non-empty buffer arrived.
    pub(super) fn delivered(&mut self, now: Instant) {
        self.phase = Phase::Capturing;
        self.deadline = Some(now + SILENCE_TIMEOUT);
    }

    pub(super) fn tick(&self, now: Instant, stopped: bool) -> Option<Ending> {
        let target = self.target.as_deref();
        if stopped {
            // A stop before the graph accepted the stream is a failed
            // open, never an empty stream masquerading as a clean end (§3).
            return Some(if self.wired || self.phase == Phase::Capturing {
                Ending::Clean
            } else {
                Ending::Fault(CaptureError::DeviceUnavailable(
                    "capture stopped before an audio source was wired".into(),
                ))
            });
        }
        match self.deadline {
            Some(deadline) if now >= deadline => Some(Ending::Fault(match self.phase {
                Phase::Discovering => CaptureError::ServiceUnresponsive(no_answer_message()),
                Phase::Linking | Phase::Capturing => CaptureError::NoFlow(no_flow_message(target)),
            })),
            _ => None,
        }
    }
}

/// How capture ended, given the audio the data thread lost before it was
/// quiesced: a loss outranks a clean end, never an earlier fault.
pub(super) fn final_ending(why: Option<Ending>, loss: Option<Loss>) -> Option<Ending> {
    match (why, loss) {
        (Some(Ending::Fault(err)), _) => Some(Ending::Fault(err)),
        (_, Some(loss)) => Some(Ending::Fault(loss.into_error())),
        (why, None) => why,
    }
}

/// The fault when the daemon never answers discovery.
pub(super) fn no_answer_message() -> String {
    format!(
        "PipeWire did not answer within {} s - is the audio service running?",
        SILENCE_TIMEOUT.as_secs()
    )
}

/// The user-facing, content-free fault when the graph has no usable source
/// at open — names the usual cause (a masked/absent session manager).
pub(super) fn no_source_message(target: Option<&str>) -> String {
    match target {
        Some(t) => format!("'{t}' is not connected - nothing in the audio graph matches it"),
        None => {
            "no audio source available - is a PipeWire session manager (e.g. WirePlumber) running?"
                .to_string()
        }
    }
}

/// The user-facing, content-free fault when an opened stream produced zero
/// buffers within the watchdog window — a dead stream, never a silent
/// "successful" empty capture.
pub(super) fn no_flow_message(target: Option<&str>) -> String {
    match target {
        Some(t) => format!(
            "no audio is flowing from '{t}' - the device may be stuck, unplugged, or the graph failed to link"
        ),
        None => {
            "no audio is flowing from the capture source - the device may be stuck, unplugged, or the graph failed to link"
                .to_string()
        }
    }
}

/// Is this node the one `target` names, as `kind` says it does?
pub(super) fn target_matches<'a>(
    kind: TargetKind,
    target: &str,
    lookup: impl Fn(&str) -> Option<&'a str>,
) -> bool {
    match kind {
        TargetKind::Name => lookup("node.name") == Some(target),
        TargetKind::Serial => lookup("object.serial") == Some(target),
        TargetKind::App => crate::nodes::map_node(lookup)
            .is_some_and(|n| n.kind == crate::nodes::NodeKind::App && n.title == target),
    }
}
