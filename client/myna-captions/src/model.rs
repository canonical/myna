//! What the daemon's `Captions` property says, and which caption to show.

use std::time::{Duration, Instant};

use serde::Deserialize;

/// One captions graph, as `myna_desktop::captions::Caption` publishes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Caption {
    pub id: String,
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub stable: usize,
    /// A step that cannot run, said once above the words.
    #[serde(default)]
    pub notice: String,
    /// Sound flows from the source; absent from a daemon that does not say.
    #[serde(default)]
    pub playing: Option<bool>,
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    captions: Vec<Caption>,
}

/// The captions the property carries; none for empty or unreadable text,
/// which is what a daemon with nothing running publishes.
pub(crate) fn parse(json: &str) -> Vec<Caption> {
    serde_json::from_str::<Wire>(json)
        .map(|wire| wire.captions)
        .ok()
        .unwrap_or_default()
}

/// What the window shows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct View {
    pub title: String,
    pub text: String,
    /// Bytes of `text` that are settled; the rest is a guess.
    pub stable: usize,
}

/// The caption to show: `preferred` when it is among them, else the graph
/// that has something to say, else the first. None when no graph is on.
/// A graph that has nothing yet shows why, when it has a reason.
pub(crate) fn view(captions: &[Caption], preferred: Option<&str>) -> Option<View> {
    Some(describe(choose(captions, preferred)?))
}

/// The caption `view` shows.
pub(crate) fn choose<'a>(captions: &'a [Caption], preferred: Option<&str>) -> Option<&'a Caption> {
    preferred
        .and_then(|id| captions.iter().find(|c| c.id == id))
        .or_else(|| captions.iter().find(|c| !c.text.is_empty()))
        .or_else(|| captions.first())
}

/// How long the last words stay after the source pauses, with fading on.
pub(crate) const KEEP: Duration = Duration::from_secs(5);

/// Whether the window is up: only while sound flows, and for [`KEEP`] after
/// a pause (for ever with fading off) once it has been. A daemon that does
/// not say whether sound flows gets a window whenever there is a caption.
#[derive(Default)]
pub(crate) struct Presence {
    shown: bool,
    quiet_since: Option<Instant>,
    /// The notice being said and since when, from the first time a window
    /// could show it.
    noticed: Option<(String, Option<Instant>)>,
}

/// How long a notice is said.
pub(crate) const NOTICE: Duration = Duration::from_secs(7);

impl Presence {
    /// The notice to put above the words now: said for [`NOTICE`] from the
    /// first time the window was up with it, and not again.
    pub(crate) fn notice(&self, now: Instant) -> Option<&str> {
        let (text, since) = self.noticed.as_ref()?;
        (now.duration_since((*since)?) < NOTICE).then_some(text.as_str())
    }

    pub(crate) fn visible(&mut self, chosen: Option<&Caption>, now: Instant, fade: bool) -> bool {
        let up = self.up(chosen, now, fade);
        let said = chosen.map(|c| c.notice.as_str()).filter(|n| !n.is_empty());
        match (said, &mut self.noticed) {
            (None, noticed) => *noticed = None,
            (Some(n), Some((text, since))) if text == n => {
                if up {
                    since.get_or_insert(now);
                }
            }
            (Some(n), noticed) => *noticed = Some((n.to_owned(), up.then_some(now))),
        }
        up
    }

    fn up(&mut self, chosen: Option<&Caption>, now: Instant, fade: bool) -> bool {
        let Some(caption) = chosen else {
            self.shown = false;
            self.quiet_since = None;
            return false;
        };
        match caption.playing {
            None => true,
            Some(true) => {
                self.shown = true;
                self.quiet_since = None;
                !caption.text.is_empty() || !caption.message.is_empty()
            }
            Some(false) => {
                if !self.shown || caption.text.is_empty() {
                    return false;
                }
                let since = *self.quiet_since.get_or_insert(now);
                !fade || now.duration_since(since) < KEEP
            }
        }
    }
}

fn describe(chosen: &Caption) -> View {
    let (text, stable) = if chosen.text.is_empty() {
        (chosen.message.clone(), 0)
    } else {
        (chosen.text.clone(), chosen.stable)
    };
    View {
        title: chosen.name.clone(),
        text,
        stable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caption(id: &str, text: &str, message: &str) -> Caption {
        Caption {
            id: id.into(),
            name: id.to_uppercase(),
            status: "listening".into(),
            message: message.into(),
            text: text.into(),
            stable: text.len(),
            notice: String::new(),
            playing: None,
        }
    }

    #[test]
    fn the_property_the_daemon_publishes_parses() {
        let json = r#"{"captions":[{"id":"talk","name":"Talk","status":"waiting",
            "message":"Firefox is not playing or not connected.","text":"Hi","stable":2}]}"#;
        let got = parse(json);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].id.as_str(), got[0].stable), ("talk", 2));
    }

    #[test]
    fn nothing_published_is_no_captions() {
        assert!(parse("").is_empty());
        assert!(parse("not json").is_empty());
        assert!(parse(r#"{"captions":[]}"#).is_empty());
    }

    #[test]
    fn no_graph_on_shows_nothing() {
        assert_eq!(view(&[], None), None);
    }

    #[test]
    fn the_graph_with_words_wins_over_a_quiet_one() {
        let all = [caption("a", "", ""), caption("b", "Hello", "")];
        assert_eq!(view(&all, None).unwrap().title, "B");
    }

    #[test]
    fn a_preferred_graph_is_shown_even_when_quiet() {
        let all = [caption("a", "", ""), caption("b", "Hello", "")];
        assert_eq!(view(&all, Some("a")).unwrap().title, "A");
    }

    #[test]
    fn a_graph_with_no_words_says_why() {
        let all = [caption("a", "", "Firefox is not connected.")];
        let shown = view(&all, None).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.stable),
            ("Firefox is not connected.", 0)
        );
    }

    fn flowing(playing: bool, text: &str, message: &str) -> Caption {
        Caption {
            playing: Some(playing),
            ..caption("a", text, message)
        }
    }

    #[test]
    fn no_window_until_sound_flows_and_none_for_old_words_or_a_silent_stream() {
        let t = Instant::now();
        let mut presence = Presence::default();
        assert!(!presence.visible(None, t, true));
        assert!(!presence.visible(Some(&flowing(false, "", "Waiting")), t, true));
        assert!(!presence.visible(Some(&flowing(false, "old", "")), t, true));
        assert!(!presence.visible(Some(&flowing(true, "", "")), t, true));
        assert!(presence.visible(Some(&flowing(true, "Hi", "")), t, true));
    }

    #[test]
    fn a_pause_keeps_the_words_five_seconds_then_the_window_goes_and_sound_brings_it_back() {
        let t = Instant::now();
        let mut presence = Presence::default();
        presence.visible(Some(&flowing(true, "Hi", "")), t, true);
        let paused = flowing(false, "Hi", "Waiting");
        let at = |s| t + Duration::from_secs(s);
        assert!(presence.visible(Some(&paused), at(1), true));
        assert!(presence.visible(Some(&paused), at(5), true));
        assert!(!presence.visible(Some(&paused), at(6), true));
        assert!(presence.visible(Some(&flowing(true, "Hi", "")), at(30), true));
        assert!(presence.visible(Some(&paused), at(31), true));
    }

    #[test]
    fn with_fading_off_the_words_stay_until_sound_plays_again() {
        let t = Instant::now();
        let mut presence = Presence::default();
        presence.visible(Some(&flowing(true, "Hi", "")), t, false);
        let paused = flowing(false, "Hi", "Waiting");
        assert!(presence.visible(Some(&paused), t + Duration::from_secs(600), false));
    }

    #[test]
    fn a_daemon_that_does_not_say_whether_sound_flows_gets_a_window() {
        let mut presence = Presence::default();
        let old = caption("a", "", "");
        assert!(presence.visible(Some(&old), Instant::now(), true));
        assert_eq!(
            parse(r#"{"captions":[{"id":"a","name":"A","status":"x"}]}"#)[0].playing,
            None
        );
    }

    #[test]
    fn a_notice_is_said_once_from_the_first_time_the_window_is_up_with_it() {
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let mut presence = Presence::default();
        let said = Caption {
            notice: "A step cannot run".into(),
            ..flowing(true, "Hi", "")
        };
        let quiet = Caption {
            playing: Some(false),
            ..said.clone()
        };
        assert!(!presence.visible(Some(&quiet), at(0), true));
        assert_eq!(presence.notice(at(0)), None, "nothing shows it yet");
        assert!(presence.visible(Some(&said), at(10), true));
        assert_eq!(presence.notice(at(11)), Some("A step cannot run"));
        assert!(presence.visible(Some(&said), at(16), true));
        assert_eq!(presence.notice(at(16)), Some("A step cannot run"));
        assert!(presence.visible(Some(&said), at(17), true));
        assert_eq!(presence.notice(at(17)), None, "said once");
        assert!(presence.visible(Some(&said), at(60), true));
        assert_eq!(presence.notice(at(60)), None, "and not again");
    }
}
