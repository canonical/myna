// tests/dbus_consumer.rs — hermetic contract test for the
// com.canonical.Myna.Dictation consumer lifecycle (feature 004, contract
// extension.md RC7–RC8 re-homed to the renderer; dbus-interface.md C8/C9).
// No session bus: the name watch and the proxy are injectable seams.

use std::cell::RefCell;
use std::rc::Rc;

use myna_hud::dbus_consumer::{DictationService, Snapshot};
use myna_hud::states::wire;

/// What the consumer told the application, in order.
#[derive(Debug, Clone, PartialEq)]
enum Event {
    State {
        state: String,
        status_message: String,
    },
    Level {
        rms: f64,
        peak: f64,
    },
    Available(bool),
}

#[derive(Default)]
struct Recorder {
    events: Vec<Event>,
}

type Shared = Rc<RefCell<Recorder>>;

fn service(recorder: &Shared) -> DictationService {
    let s1 = Rc::clone(recorder);
    let s2 = Rc::clone(recorder);
    let s3 = Rc::clone(recorder);
    DictationService::builder()
        .on_state_changed(move |state, status_message| {
            s1.borrow_mut().events.push(Event::State {
                state: state.to_string(),
                status_message: status_message.to_string(),
            });
        })
        .on_level(move |rms, peak| {
            s2.borrow_mut().events.push(Event::Level { rms, peak });
        })
        .on_availability_changed(move |available| {
            s3.borrow_mut().events.push(Event::Available(available));
        })
        .build()
}

// --- RC7: dormant while the name has no owner -----------------------------

#[test]
fn x7_dormant_without_an_owner() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    assert!(
        recorder.borrow().events.is_empty(),
        "no state emissions and no error surfaced while dormant"
    );
}

// --- RC8: name-appeared connects and reflects the current State -----------

#[test]
fn x8_name_appeared_reflects_the_current_state() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot {
        state: wire::RECORDING.into(),
        status_message: "Listening".into(),
        audio_rms: 0.2,
        audio_peak: 0.4,
        ..Default::default()
    });

    let events = recorder.borrow().events.clone();
    assert!(
        events.contains(&Event::Available(true)),
        "availability is announced"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::State { state, .. } if state == wire::RECORDING)),
        "the current State is reflected on connect: {events:?}"
    );
}

// --- RC8: name-vanished clears to idle (daemon crash/exit) ---------------

#[test]
fn x8_name_vanished_clears_to_idle() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot {
        state: wire::RECORDING.into(),
        status_message: "Listening".into(),
        ..Default::default()
    });
    recorder.borrow_mut().events.clear();
    svc.simulate_name_vanished();

    let events = recorder.borrow().events.clone();
    assert_eq!(
        events.first(),
        Some(&Event::State {
            state: wire::IDLE.into(),
            status_message: String::new()
        }),
        "clears to idle, not frozen mid-session"
    );
    assert!(events.contains(&Event::Available(false)));
}

// --- Property pushes: state transitions and levels ----------------------

#[test]
fn properties_changed_forwards_state_and_levels() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot {
        state: wire::LOADING.into(),
        ..Default::default()
    });
    recorder.borrow_mut().events.clear();

    svc.simulate_properties_changed(Snapshot {
        state: wire::RECORDING.into(),
        status_message: "Listening".into(),
        audio_rms: 0.5,
        audio_peak: 0.7,
        ..Default::default()
    });

    let events = recorder.borrow().events.clone();
    assert!(
        events.contains(&Event::State {
            state: wire::RECORDING.into(),
            status_message: "Listening".into()
        }),
        "state transition forwarded"
    );
    assert!(
        events.contains(&Event::Level {
            rms: 0.5,
            peak: 0.7
        }),
        "levels forwarded"
    );
}

// Every visible state carries its publisher-owned, content-free status label.
#[test]
fn status_message_travels_with_every_state() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot::default());
    recorder.borrow_mut().events.clear();
    svc.simulate_properties_changed(Snapshot {
        state: wire::ERROR.into(),
        status_message: "Microphone unavailable".into(),
        ..Default::default()
    });
    assert!(
        recorder.borrow().events.contains(&Event::State {
            state: wire::ERROR.into(),
            status_message: "Microphone unavailable".into()
        }),
        "the error status message travels with the state"
    );

    svc.simulate_properties_changed(Snapshot {
        state: wire::TRANSCRIBING.into(),
        status_message: "Transcribing".into(),
        ..Default::default()
    });
    assert!(
        recorder.borrow().events.contains(&Event::State {
            state: wire::TRANSCRIBING.into(),
            status_message: "Transcribing".into()
        }),
        "the non-error status message travels with the state"
    );
}

// --- R16a regression: level updates are NEVER deduplicated --------------
// The renderer uses ARRIVAL TIME, not value, to detect a stale stream, so a
// steady voice (which legitimately repeats the same quantized RMS/peak for
// consecutive pumps) must keep refreshing that timestamp. Dropping
// "unchanged" updates made the meter decay to floor mid-speech.

#[test]
fn r16a_repeated_levels_are_still_forwarded() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot::default());
    recorder.borrow_mut().events.clear();

    for _ in 0..3 {
        svc.simulate_properties_changed(Snapshot {
            state: wire::RECORDING.into(),
            status_message: "Listening".into(),
            audio_rms: 0.31,
            audio_peak: 0.42,
            ..Default::default()
        });
    }
    let levels = recorder
        .borrow()
        .events
        .iter()
        .filter(|e| matches!(e, Event::Level { .. }))
        .count();
    assert_eq!(
        levels, 3,
        "every level arrival is forwarded, identical or not"
    );
}

// The *state* descriptor, by contrast, IS deduplicated — the publisher
// pushes the whole property set on every level tick, and re-emitting an
// unchanged state would restart notice timers.
#[test]
fn repeated_states_are_deduplicated() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot {
        state: wire::RECORDING.into(),
        status_message: "Listening".into(),
        ..Default::default()
    });
    recorder.borrow_mut().events.clear();

    for _ in 0..3 {
        svc.simulate_properties_changed(Snapshot {
            state: wire::RECORDING.into(),
            status_message: "Listening".into(),
            audio_rms: 0.1,
            audio_peak: 0.2,
            ..Default::default()
        });
    }
    let states = recorder
        .borrow()
        .events
        .iter()
        .filter(|e| matches!(e, Event::State { .. }))
        .count();
    assert_eq!(states, 0, "an unchanged state is not re-emitted");
}

// --- C8: unknown state values pass through untouched --------------------
// The consumer never interprets the wire value; the descriptor mapping owns
// the unknown-tolerance rule, so an additive value must reach it intact.

#[test]
fn c8_unknown_state_passes_through() {
    let recorder: Shared = Rc::default();
    let mut svc = service(&recorder);
    svc.enable();
    svc.simulate_name_appeared(Snapshot {
        state: "quantizing".into(),
        ..Default::default()
    });
    assert!(
        recorder
            .borrow()
            .events
            .iter()
            .any(|e| matches!(e, Event::State { state, .. } if state == "quantizing")),
        "additive values are forwarded verbatim"
    );
}

// --- Long steps: Activity and Announcement ---------------------------------

fn announcement(seq: u64, text: &str) -> String {
    format!(r#"{{"seq":{seq},"text":"{text}"}}"#)
}

fn activity(text: &str) -> String {
    format!(r#"{{"kind":"step","text":"{text}","since_ms":1,"show_after_s":5}}"#)
}

/// A service that records what it said and what it was doing.
fn listening() -> (DictationService, Rc<RefCell<Vec<String>>>) {
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    let (said, doing) = (Rc::clone(&log), Rc::clone(&log));
    let mut svc = DictationService::builder()
        .on_announcement(move |a| said.borrow_mut().push(format!("say {}", a.text)))
        .on_activity_changed(move |a| {
            doing
                .borrow_mut()
                .push(format!("do {}", a.map_or("-".into(), |a| a.text)));
        })
        .build();
    svc.enable();
    (svc, log)
}

#[test]
fn an_announcement_is_said_once_even_when_the_snapshot_repeats() {
    let (mut svc, log) = listening();
    svc.simulate_name_appeared(Snapshot::default());
    let snap = |seq, text: &str| Snapshot {
        announcement: announcement(seq, text),
        ..Default::default()
    };
    svc.simulate_properties_changed(snap(1, "Running Ask AI"));
    svc.simulate_properties_changed(snap(1, "Running Ask AI"));
    svc.simulate_properties_changed(snap(2, "Running Ask AI"));
    let said: Vec<_> = log
        .borrow()
        .iter()
        .filter(|l| l.starts_with("say"))
        .cloned()
        .collect();
    assert_eq!(said, ["say Running Ask AI", "say Running Ask AI"]);
}

#[test]
fn what_was_announced_before_the_hud_came_is_not_replayed() {
    let (mut svc, log) = listening();
    svc.simulate_name_appeared(Snapshot {
        announcement: announcement(7, "Still running Ask AI"),
        ..Default::default()
    });
    assert!(
        log.borrow().iter().all(|l| !l.starts_with("say")),
        "{:?}",
        log.borrow()
    );
    svc.simulate_properties_changed(Snapshot {
        announcement: announcement(8, "Ask AI finished"),
        ..Default::default()
    });
    assert!(log.borrow().contains(&"say Ask AI finished".to_string()));
}

#[test]
fn the_activity_follows_the_publisher_and_clears_when_it_goes() {
    let (mut svc, log) = listening();
    svc.simulate_name_appeared(Snapshot {
        activity: activity("Ask AI"),
        ..Default::default()
    });
    svc.simulate_properties_changed(Snapshot {
        activity: activity("Ask AI"),
        ..Default::default()
    });
    svc.simulate_properties_changed(Snapshot::default());
    svc.simulate_properties_changed(Snapshot {
        activity: activity("Ask AI"),
        ..Default::default()
    });
    svc.simulate_name_vanished();
    let doing: Vec<_> = log
        .borrow()
        .iter()
        .filter(|l| l.starts_with("do"))
        .cloned()
        .collect();
    assert_eq!(doing, ["do Ask AI", "do -", "do Ask AI", "do -"]);
}

#[test]
fn a_publisher_without_the_properties_changes_nothing() {
    let (mut svc, log) = listening();
    svc.simulate_name_appeared(Snapshot {
        state: wire::RECORDING.into(),
        ..Default::default()
    });
    svc.simulate_properties_changed(Snapshot {
        state: wire::IDLE.into(),
        ..Default::default()
    });
    assert_eq!(*log.borrow(), ["do -"], "only the first, empty reading");
}

// --- the held-text draft ----------------------------------------------------

type Drafts = Rc<RefCell<Vec<(String, String)>>>;

fn drafting() -> (DictationService, Drafts) {
    let drafts: Drafts = Rc::default();
    let seen = Rc::clone(&drafts);
    let mut svc = DictationService::builder()
        .on_draft_changed(move |text, tail| {
            seen.borrow_mut().push((text.to_owned(), tail.to_owned()));
        })
        .build();
    svc.enable();
    (svc, drafts)
}

fn held(text: &str, tail: &str) -> Snapshot {
    Snapshot {
        state: wire::RECORDING.into(),
        draft_text: text.into(),
        draft_tail: tail.into(),
        ..Default::default()
    }
}

fn pair(text: &str, tail: &str) -> (String, String) {
    (text.to_owned(), tail.to_owned())
}

#[test]
fn the_draft_follows_the_publisher_once_per_change() {
    let (mut svc, drafts) = drafting();
    svc.simulate_name_appeared(held("", "the quick"));
    // Level ticks push the whole set again: an unchanged draft is not news.
    svc.simulate_properties_changed(held("", "the quick"));
    svc.simulate_properties_changed(held("The quick brown fox.", "jumps"));
    svc.simulate_properties_changed(held("", ""));
    assert_eq!(
        *drafts.borrow(),
        [
            pair("", "the quick"),
            pair("The quick brown fox.", "jumps"),
            pair("", ""),
        ]
    );
}

#[test]
fn the_draft_clears_when_the_publisher_goes() {
    let (mut svc, drafts) = drafting();
    svc.simulate_name_appeared(held("Held back.", ""));
    svc.simulate_name_vanished();
    // A publisher back with nothing held shows nothing new.
    svc.simulate_name_appeared(held("", ""));
    assert_eq!(*drafts.borrow(), [pair("Held back.", ""), pair("", "")]);
}
