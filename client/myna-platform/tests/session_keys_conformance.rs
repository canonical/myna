//! The session keys suite against an in-memory desktop, and against that
//! backend with one flaw each, which the suite must reject.

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use myna_platform::Subscription;
use myna_platform::conformance::session_keys::{Fixture, run};
use myna_platform::session_keys::{
    GrabError, Key, NoSessionKeys, SessionKeys, SessionKeysCapabilities,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flaw {
    None,
    LeaksToTheApplication,
    KeepsTheKeyAfterDrop,
    RelaysRepeats,
}

type Held = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

struct Memory {
    held: Held,
    flaw: Flaw,
}

impl SessionKeys for Memory {
    fn capabilities(&self) -> SessionKeysCapabilities {
        SessionKeysCapabilities { grab: true }
    }

    fn grab(
        &self,
        _key: Key,
        on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Subscription, GrabError> {
        *self.held.lock().unwrap() = Some(Arc::from(on_press));
        let (held, flaw) = (Arc::clone(&self.held), self.flaw);
        Ok(Subscription::new(move || {
            if flaw != Flaw::KeepsTheKeyAfterDrop {
                *held.lock().unwrap() = None;
            }
        }))
    }
}

struct Desk {
    held: Held,
    app: usize,
    flaw: Flaw,
    grabs: bool,
}

impl Desk {
    fn new(flaw: Flaw) -> Self {
        Self {
            held: Held::default(),
            app: 0,
            flaw,
            grabs: true,
        }
    }

    fn deliver(&mut self) {
        let held = self.held.lock().unwrap().clone();
        match held {
            Some(on_press) => {
                on_press();
                if self.flaw == Flaw::LeaksToTheApplication {
                    self.app += 1;
                }
            }
            None => self.app += 1,
        }
    }
}

impl Fixture for Desk {
    fn setup(&mut self) -> Box<dyn SessionKeys> {
        *self.held.lock().unwrap() = None;
        if !self.grabs {
            return Box::new(NoSessionKeys);
        }
        Box::new(Memory {
            held: Arc::clone(&self.held),
            flaw: self.flaw,
        })
    }

    fn press(&mut self, _key: Key) {
        self.deliver();
    }

    fn hold(&mut self, _key: Key, repeats: usize) {
        self.deliver();
        if self.flaw == Flaw::RelaysRepeats {
            for _ in 0..repeats {
                self.deliver();
            }
        }
    }

    fn app_received(&mut self, _key: Key) -> usize {
        self.app
    }
}

#[test]
fn the_reference_passes() {
    let report = run(&mut Desk::new(Flaw::None));
    assert_eq!(report.passed.len(), 6);
    assert_eq!(report.not_applicable, <[&str; 0]>::default());
}

#[test]
fn a_desktop_that_cannot_grab_says_so_and_nothing_more() {
    let mut desk = Desk::new(Flaw::None);
    desk.grabs = false;
    let report = run(&mut desk);
    assert_eq!(report.passed, ["no_grab_says_unavailable"]);
    assert_eq!(report.not_applicable.len(), 6);
}

#[test]
fn each_flaw_is_rejected() {
    for flaw in [
        Flaw::LeaksToTheApplication,
        Flaw::KeepsTheKeyAfterDrop,
        Flaw::RelaysRepeats,
    ] {
        let caught = catch_unwind(AssertUnwindSafe(|| run(&mut Desk::new(flaw))));
        assert!(caught.is_err(), "a flawed backend passed the suite");
    }
}
