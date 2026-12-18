//! A step that takes its time and says what it is doing, for tests: it
//! sleeps `seconds`, reporting each of `statuses` in turn, then hands the
//! text back as it came. Built only with the `test-steps` feature, never
//! into a shipped provider.

use std::path::Path;
use std::time::{Duration, Instant};

use myna_graphs::text_wire::{Capability, StepProgress};

use crate::models::Manifest;
use crate::provider::{Model, Output, Params, Refused};

pub(crate) struct Slow {
    capability: Capability,
    seconds: u64,
    statuses: Vec<String>,
}

pub(crate) fn build(_: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let seconds = manifest
        .rest
        .get("seconds")
        .and_then(serde_json::Value::as_u64)
        .ok_or("no seconds")?;
    let statuses = manifest
        .rest
        .get("statuses")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok(Box::new(Slow {
        capability: manifest.capability,
        seconds,
        statuses,
    }))
}

impl Model for Slow {
    fn capability(&self) -> Capability {
        self.capability.clone()
    }

    fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
        Ok(())
    }

    fn run(&mut self, text: &str, params: &Params, deadline: Instant) -> Result<Output, Refused> {
        self.run_reporting(text, params, deadline, &mut |_| true)
    }

    fn run_reporting(
        &mut self,
        text: &str,
        _: &Params,
        deadline: Instant,
        report: &mut dyn FnMut(StepProgress) -> bool,
    ) -> Result<Output, Refused> {
        let each =
            (self.seconds / u64::try_from(self.statuses.len().max(1)).unwrap_or(u64::MAX)).max(1);
        for second in 0..self.seconds {
            if Instant::now() >= deadline {
                return Err(Refused("out of time".into()));
            }
            let at = usize::try_from(second / each).unwrap_or(0) % self.statuses.len().max(1);
            let listening = report(StepProgress {
                status: self.statuses.get(at).cloned().unwrap_or_default(),
                percent: u8::try_from(second * 100 / self.seconds).ok(),
            });
            if !listening {
                return Err(Refused("stopped".into()));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(Output::text(text.to_owned()))
    }
}
