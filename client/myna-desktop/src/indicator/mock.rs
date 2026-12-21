//! `MockIndicator` — the hermetic activity-indicator fixture (T008).
//!
//! Records the `IndicatorState` sequence so controller tests can
//! assert the state timeline (Recording→Transcribing→Finalizing→Hidden, error
//! states) with no GTK and no display.
//! (contract indicator.md N-mapping tests).

#![expect(clippy::unwrap_used, reason = "test-support mock indicator")]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use super::{Indicator, IndicatorState, InputLevels};

/// A hermetic [`Indicator`] that records every state it is shown. Clone the log
/// handle (`.log()`) before moving the mock into the controller.
#[derive(Debug, Default)]
pub struct MockIndicator {
    log: Arc<Mutex<Vec<IndicatorState>>>,
    last_errors: Arc<Mutex<Vec<(String, String)>>>,
    input_levels: Arc<Mutex<Vec<InputLevels>>>,
    backend_warnings: Arc<Mutex<Vec<String>>>,
    audio_drops: Arc<Mutex<Vec<u64>>>,
}

impl MockIndicator {
    pub fn new() -> Self {
        Self::default()
    }

    /// A shared handle to the recorded state sequence.
    pub fn log(&self) -> Arc<Mutex<Vec<IndicatorState>>> {
        Arc::clone(&self.log)
    }

    /// A shared handle to every `(headline, detail)` recorded as the last
    /// error, in order.
    pub fn last_errors(&self) -> Arc<Mutex<Vec<(String, String)>>> {
        Arc::clone(&self.last_errors)
    }

    /// A shared handle to every session's published input levels, in order.
    pub fn input_levels(&self) -> Arc<Mutex<Vec<InputLevels>>> {
        Arc::clone(&self.input_levels)
    }

    /// A shared handle to every count of dropped audio shown, in order.
    pub fn audio_drops(&self) -> Arc<Mutex<Vec<u64>>> {
        Arc::clone(&self.audio_drops)
    }

    /// A shared handle to every published backend warning, in order.
    pub fn backend_warnings(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.backend_warnings)
    }
}

#[async_trait]
impl Indicator for MockIndicator {
    async fn set_state(&mut self, state: IndicatorState) {
        self.log.lock().unwrap().push(state);
    }

    async fn set_last_error(&mut self, headline: &str, detail: &str) {
        self.last_errors
            .lock()
            .unwrap()
            .push((headline.to_string(), detail.to_string()));
    }

    async fn set_input_levels(&mut self, levels: InputLevels) {
        self.input_levels.lock().unwrap().push(levels);
    }

    async fn set_audio_drops(&mut self, not_active: u64) {
        self.audio_drops.lock().unwrap().push(not_active);
    }

    async fn set_backend_warning(&mut self, headline: &str) {
        self.backend_warnings
            .lock()
            .unwrap()
            .push(headline.to_string());
    }
}
