//! What the daemon's `Captions` property says, and which caption to show.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use myna_core::diarization::{CaptionSpeakerTurn, resolved_speaker_name};
use serde::Deserialize;

/// One captions graph, as `myna_desktop::captions::Caption` publishes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Caption {
    pub id: String,
    pub name: String,
    /// The app or device followed, and the stream's own name.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub stream: String,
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
    /// Speaker turns mapped onto settled words (`text[..stable]`).
    #[serde(default)]
    pub turns: Vec<CaptionSpeakerTurn>,
    /// The setup has Captions on screen among its outputs; a daemon that
    /// does not say is taken to have it.
    #[serde(default = "yes")]
    pub overlay: bool,
    /// What to ask `CaptionsPast` for to get the words before `text`; 0 when
    /// there are none.
    #[serde(default)]
    pub past: u64,
}

impl Caption {
    /// What the box is called: the app and the stream, else the setup's name.
    pub(crate) fn title(&self) -> String {
        let named: Vec<&str> = [&self.source, &self.stream]
            .into_iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        if named.is_empty() {
            self.name.clone()
        } else {
            named.join(" \u{b7} ")
        }
    }
}

#[derive(Deserialize)]
struct Said {
    speaker: Option<u32>,
    text: String,
}

/// A page of what was said before, as the daemon's `CaptionsPast` gives it:
/// its words, a line for each speaker's, and what to ask for next.
#[derive(Deserialize)]
pub(crate) struct Page {
    said: Vec<Said>,
    pub before: u64,
}

impl Page {
    /// None for what is no page, as from a daemon with no past to give.
    pub(crate) fn parse(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }

    pub(crate) fn text(&self, names: &HashMap<u32, String>) -> String {
        let line = |said: &Said| match said.speaker {
            Some(id) => format!("{}: {}", resolved_speaker_name(id, names), said.text),
            None => said.text.clone(),
        };
        self.said.iter().map(line).collect::<Vec<_>>().join("\n")
    }
}

fn yes() -> bool {
    true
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
    /// Distinct 1-based speaker ids present in settled turns, in order of first speech.
    pub speakers: Vec<u32>,
}

/// The caption to show: `preferred` when it is among them, else the graph
/// that has something to say, else the first. None when no graph is on.
/// A graph that has nothing yet shows why, when it has a reason.
#[cfg(test)]
pub(crate) fn view(captions: &[Caption], preferred: Option<&str>) -> Option<View> {
    view_with_names(captions, preferred, &HashMap::new())
}

/// Like [`view`], rendering settled speaker turns with session-only `names`.
pub(crate) fn view_with_names(
    captions: &[Caption],
    preferred: Option<&str>,
    names: &HashMap<u32, String>,
) -> Option<View> {
    Some(describe(choose(captions, preferred)?, names))
}

/// The caption `view` shows.
pub(crate) fn choose<'a>(captions: &'a [Caption], preferred: Option<&str>) -> Option<&'a Caption> {
    let captions: Vec<&Caption> = captions.iter().filter(|c| c.overlay).collect();
    preferred
        .and_then(|id| captions.iter().find(|c| c.id == id))
        .or_else(|| captions.iter().find(|c| !c.text.is_empty()))
        .or_else(|| captions.first())
        .copied()
}

/// How long the last words stay after the source pauses, with fading on.
#[cfg(not(test))]
pub(crate) const KEEP: Duration = Duration::from_secs(5);
#[cfg(test)]
pub(crate) const KEEP: Duration = Duration::from_millis(600);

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

fn describe(chosen: &Caption, names: &HashMap<u32, String>) -> View {
    if chosen.text.is_empty() {
        return View {
            title: chosen.title(),
            text: chosen.message.clone(),
            stable: 0,
            speakers: Vec::new(),
        };
    }
    if chosen.turns.is_empty() {
        return View {
            title: chosen.title(),
            text: chosen.text.clone(),
            stable: chosen.stable,
            speakers: Vec::new(),
        };
    }
    let stable_end = chosen.stable.min(chosen.text.len());
    let settled = chosen.text.get(..stable_end).unwrap_or("");
    let tail = chosen.text.get(stable_end..).unwrap_or("");
    let mut lines = Vec::new();
    let mut speakers = Vec::new();
    let mut cursor = 0;

    for t in &chosen.turns {
        let start = t.start.min(settled.len());
        let end = t.end.min(settled.len());
        if end <= start {
            continue;
        }
        let Some(seg) = settled.get(start..end).map(str::trim) else {
            continue;
        };
        cursor = cursor.max(end);
        if seg.is_empty() {
            continue;
        }
        if !speakers.contains(&t.speaker) {
            speakers.push(t.speaker);
        }
        let label = resolved_speaker_name(t.speaker, names);
        lines.push(format!("{label}: {seg}"));
    }
    if let Some(rest) = settled
        .get(cursor..)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(rest.to_owned());
    }
    let mut rendered = lines.join("\n");
    let stable = rendered.len();
    if !tail.is_empty() {
        if !rendered.is_empty() && !tail.starts_with(char::is_whitespace) {
            rendered.push(' ');
        }
        rendered.push_str(tail);
    }
    View {
        title: chosen.title(),
        text: rendered,
        stable,
        speakers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_the_past_names_who_spoke() {
        let json = r#"{"said":[{"speaker":2,"text":"Hi."},{"text":"Well."}],"before":4}"#;
        let page = Page::parse(json).unwrap();
        assert_eq!(page.before, 4);
        assert_eq!(page.text(&HashMap::new()), "Speaker 2: Hi.\nWell.");
        let names = HashMap::from([(2, "Ann".to_owned())]);
        assert_eq!(page.text(&names), "Ann: Hi.\nWell.");
        assert!(Page::parse("").is_none());
    }

    fn caption(id: &str, text: &str, message: &str) -> Caption {
        Caption {
            id: id.into(),
            name: id.to_uppercase(),
            source: String::new(),
            stream: String::new(),
            status: "listening".into(),
            message: message.into(),
            text: text.into(),
            stable: text.len(),
            notice: String::new(),
            playing: None,
            turns: Vec::new(),
            overlay: true,
            past: 0,
        }
    }

    #[test]
    fn a_setup_that_is_not_on_screen_never_gets_the_window() {
        let mut voice = caption("v", "Hello", "");
        voice.overlay = false;
        let all = [voice.clone(), caption("b", "", "")];
        assert_eq!(view(&all, Some("v")).unwrap().title, "B");
        assert_eq!(view(&[voice], None), None);
    }

    #[test]
    fn a_daemon_that_does_not_say_has_captions_on_screen() {
        let got = parse(r#"{"captions":[{"id":"a","name":"A","status":"x"}]}"#);
        assert!(got[0].overlay);
        let got = parse(r#"{"captions":[{"id":"a","name":"A","status":"x","overlay":false}]}"#);
        assert!(!got[0].overlay);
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
        assert_eq!(parse(""), <[Caption; 0]>::default());
        assert_eq!(parse("not json"), <[Caption; 0]>::default());
        assert_eq!(parse(r#"{"captions":[]}"#), <[Caption; 0]>::default());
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
    fn a_pause_keeps_the_words_a_while_then_the_window_goes_and_sound_brings_it_back() {
        let t = Instant::now();
        let mut presence = Presence::default();
        presence.visible(Some(&flowing(true, "Hi", "")), t, true);
        let paused = flowing(false, "Hi", "Waiting");
        let at = |d: Duration| t + d;
        let second = Duration::from_millis(100);
        assert!(presence.visible(Some(&paused), at(second), true));
        assert!(presence.visible(Some(&paused), at(KEEP), true));
        assert!(!presence.visible(Some(&paused), at(KEEP + second), true));
        assert!(presence.visible(Some(&flowing(true, "Hi", "")), at(KEEP * 6), true));
        assert!(presence.visible(Some(&paused), at(KEEP * 6 + second), true));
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

    #[test]
    fn speaker_turns_label_settled_words_and_apply_session_renames() {
        let json = r#"{"captions":[{"id":"m","name":"Call","status":"listening",
            "text":"Hello there. Hi back. Unsettled","stable":21,"playing":true,
            "turns":[{"speaker":1,"start":0,"end":12},{"speaker":2,"start":13,"end":21}]}]}"#;
        let caps = parse(json);
        let default_view = view(&caps, None).unwrap();
        assert_eq!(default_view.speakers, vec![1, 2]);
        assert_eq!(
            default_view.text,
            "Speaker 1: Hello there.\nSpeaker 2: Hi back. Unsettled"
        );
        assert_eq!(
            default_view.text.get(..default_view.stable),
            Some("Speaker 1: Hello there.\nSpeaker 2: Hi back.")
        );

        let mut names = HashMap::new();
        names.insert(2, "Alice".to_owned());
        let renamed = view_with_names(&caps, None, &names).unwrap();
        assert_eq!(
            renamed.text,
            "Speaker 1: Hello there.\nAlice: Hi back. Unsettled"
        );
    }

    #[test]
    fn a_box_is_titled_by_its_app_and_stream_else_by_its_setup() {
        let json = r#"{"captions":[
            {"id":"a","name":"Caption a call","status":"listening","source":"Firefox","stream":"playback"},
            {"id":"b","name":"Caption a call","status":"listening"}]}"#;
        let all = parse(json);
        assert_eq!(all[0].title(), "Firefox \u{b7} playback");
        assert_eq!(all[1].title(), "Caption a call");
    }
}
