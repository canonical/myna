//! The text-output boundary (plan T41, stands in for T22) — a [`TextSink`]
//! consumes the orchestrator's [`OrchestratorEvent`]s and renders them. The real
//! `IBus` injector (T22) implements the same trait; the demo mock prints to
//! stdout, and a collecting mock captures events for tests.

use async_trait::async_trait;

use crate::fsm::OrchestratorEvent;

/// Where committed text and lifecycle events go. Commit-only for the MVP — only
/// `Final`/`Done` text is ever inserted; `Snippet` is unstable UI and is never
/// committed (the "no retraction" invariant).
#[async_trait]
pub trait TextSink: Send {
    async fn emit(&mut self, event: OrchestratorEvent);
}

/// Prints a human-readable dictation session to stdout, mirroring the feedback
/// in `dev/dictate.py` (loading indicator, committed segments, final line,
/// errors).
#[derive(Debug, Default)]
pub struct StdoutSink;

#[async_trait]
impl TextSink for StdoutSink {
    #[expect(
        clippy::print_stdout,
        clippy::print_stderr,
        reason = "StdoutSink renders human-readable CLI dictation events to stdout and stderr"
    )]
    async fn emit(&mut self, event: OrchestratorEvent) {
        match event {
            OrchestratorEvent::Loading => println!("⏳ loading model…"),
            OrchestratorEvent::Ready => println!("🎤 ready — listening"),
            OrchestratorEvent::Transcribing => {}
            OrchestratorEvent::Language(language) => println!("   [{language}]"),
            OrchestratorEvent::Snippet(text) => println!("   … {text}"),
            OrchestratorEvent::Final(text) => println!("   » {text}"),
            OrchestratorEvent::Segments(_) => {}
            // T034: unstable hypothesis — `~` prefix, display-only.
            OrchestratorEvent::Unstable(text) => println!("   ~ {text}"),
            OrchestratorEvent::Done(text) if text.trim().is_empty() => {
                println!("✓ (no speech detected)");
            }
            OrchestratorEvent::Done(text) => println!("✓ {text}"),
            OrchestratorEvent::CaptureLost { fault } => {
                // Not the failure itself: the utterance is being finished with
                // the audio captured before it, and the error follows the text.
                eprintln!(
                    "⚠ {}: {} - finishing with what was captured",
                    fault.headline, fault.detail
                );
            }
            OrchestratorEvent::Warning { notice, .. } => {
                eprintln!("⚠ {}: {}", notice.headline, notice.detail);
            }
            OrchestratorEvent::Error { code, failure } => {
                eprintln!("✗ {} [{code}]: {}", failure.headline, failure.detail);
            }
            OrchestratorEvent::AudioDropped => {
                eprintln!("  (dropped audio: session not accepting audio)");
            }
        }
    }
}

/// Captures every event for assertions in tests.
#[derive(Debug, Default)]
pub struct CollectingSink {
    pub events: Vec<OrchestratorEvent>,
}

impl CollectingSink {
    /// The committed segment texts, in order (`Final` events).
    pub fn finals(&self) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| {
                if let OrchestratorEvent::Final(t) = e {
                    Some(t.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    /// The full transcript, if the session completed (`Done`).
    pub fn done(&self) -> Option<String> {
        self.events.iter().rev().find_map(|e| {
            if let OrchestratorEvent::Done(t) = e {
                Some(t.clone())
            } else {
                None
            }
        })
    }
}

#[async_trait]
impl TextSink for CollectingSink {
    async fn emit(&mut self, event: OrchestratorEvent) {
        self.events.push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "MYNA_SINK_TEST_CHILD";

    fn run_events() {
        let mut sink = StdoutSink;
        let events = [
            OrchestratorEvent::Loading,
            OrchestratorEvent::Ready,
            OrchestratorEvent::Transcribing,
            OrchestratorEvent::Language("fr".into()),
            OrchestratorEvent::Snippet("so".into()),
            OrchestratorEvent::Final("soon".into()),
            OrchestratorEvent::Unstable("soonish".into()),
            OrchestratorEvent::Done("soon enough".into()),
            OrchestratorEvent::Done("  ".into()),
        ];
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for event in events {
            rt.block_on(sink.emit(event));
        }
    }

    /// stdout is process-global, so the events are printed by a child run of
    /// this very test and read back from its pipe.
    #[test]
    fn the_stdout_sink_prints_each_event_as_a_line() {
        if std::env::var_os(CHILD).is_some() {
            println!("\nBEGIN");
            run_events();
            println!("END");
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sink::tests::the_stdout_sink_prints_each_event_as_a_line",
            ])
            .args(["--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let printed: Vec<&str> = text
            .lines()
            .skip_while(|l| *l != "BEGIN")
            .skip(1)
            .take_while(|l| *l != "END")
            .collect();
        assert_eq!(
            printed,
            [
                "⏳ loading model…",
                "🎤 ready — listening",
                "   [fr]",
                "   … so",
                "   » soon",
                "   ~ soonish",
                "✓ soon enough",
                "✓ (no speech detected)",
            ]
        );
    }
}
