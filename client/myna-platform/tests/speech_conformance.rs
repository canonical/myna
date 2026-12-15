//! The speech suite against an in-memory reference, and against that
//! backend with one flaw each, which the suite must reject.

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures_util::FutureExt;
use myna_platform::conformance::speech::{Fixture, Said, run};
use myna_platform::speech::{SpeakError, Speaker};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flaw {
    None,
    SpeaksBlank,
    EatsDotLines,
    DropsLanguage,
}

struct Memory {
    heard: Arc<Mutex<Vec<Said>>>,
    flaw: Flaw,
}

#[async_trait]
impl Speaker for Memory {
    async fn speak(
        &self,
        text: &str,
        language: Option<&str>,
        _voice: Option<&str>,
    ) -> Result<(), SpeakError> {
        if text.trim().is_empty() && self.flaw != Flaw::SpeaksBlank {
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
        let language = language.filter(|_| self.flaw != Flaw::DropsLanguage);
        self.heard
            .lock()
            .unwrap()
            .push((text, language.map(str::to_owned)));
        Ok(())
    }
}

struct Desk {
    heard: Arc<Mutex<Vec<Said>>>,
    flaw: Flaw,
}

impl Fixture for Desk {
    fn setup(&mut self) -> Box<dyn Speaker> {
        self.heard.lock().unwrap().clear();
        Box::new(Memory {
            heard: Arc::clone(&self.heard),
            flaw: self.flaw,
        })
    }

    fn said(&mut self) -> Vec<Said> {
        self.heard.lock().unwrap().clone()
    }
}

fn desk(flaw: Flaw) -> Desk {
    Desk {
        heard: Arc::default(),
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
    for flaw in [Flaw::SpeaksBlank, Flaw::EatsDotLines, Flaw::DropsLanguage] {
        let caught = AssertUnwindSafe(async { run(&mut desk(flaw)).await })
            .catch_unwind()
            .await;
        assert!(caught.is_err(), "a flawed speaker passed the suite");
    }
}
