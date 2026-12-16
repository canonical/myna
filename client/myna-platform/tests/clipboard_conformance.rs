//! The clipboard suite against an in-memory reference, and against that
//! backend with one flaw each, which the suite must reject.

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures_util::FutureExt;
use myna_platform::clipboard::{Clipboard, ClipboardError};
use myna_platform::conformance::clipboard::{Fixture, run};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flaw {
    None,
    ClearsOnBlank,
    EatsDotLines,
    Appends,
}

struct Memory {
    held: Arc<Mutex<String>>,
    flaw: Flaw,
}

#[async_trait]
impl Clipboard for Memory {
    async fn set_text(&self, text: &str) -> Result<(), ClipboardError> {
        let mut held = self.held.lock().unwrap();
        if text.trim().is_empty() {
            if self.flaw == Flaw::ClearsOnBlank {
                held.clear();
            }
            return Ok(());
        }
        let text = if self.flaw == Flaw::EatsDotLines {
            text.lines()
                .filter(|l| !l.starts_with('.'))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            text.to_owned()
        };
        if self.flaw == Flaw::Appends {
            held.push_str(&text);
        } else {
            *held = text;
        }
        Ok(())
    }
}

struct Desk {
    held: Arc<Mutex<String>>,
    flaw: Flaw,
}

impl Fixture for Desk {
    fn setup(&mut self, before: &str) -> Box<dyn Clipboard> {
        before.clone_into(&mut self.held.lock().unwrap());
        Box::new(Memory {
            held: Arc::clone(&self.held),
            flaw: self.flaw,
        })
    }

    fn contents(&mut self) -> String {
        self.held.lock().unwrap().clone()
    }
}

fn desk(flaw: Flaw) -> Desk {
    Desk {
        held: Arc::default(),
        flaw,
    }
}

#[tokio::test]
async fn the_reference_passes() {
    let report = run(&mut desk(Flaw::None)).await;
    assert_eq!(report.passed.len(), 3);
}

#[tokio::test]
async fn each_flaw_is_rejected() {
    for flaw in [Flaw::ClearsOnBlank, Flaw::EatsDotLines, Flaw::Appends] {
        let caught = AssertUnwindSafe(async { run(&mut desk(flaw)).await })
            .catch_unwind()
            .await;
        assert!(caught.is_err(), "a flawed clipboard passed the suite");
    }
}
