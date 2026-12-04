//! What the daemon's `Captions` property says, and which caption to show.

use serde::Deserialize;

/// One captions graph, as `myna_desktop::captions::Caption` publishes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Caption {
    pub id: String,
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub stable: usize,
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    captions: Vec<Caption>,
}

/// The captions the property carries; none for empty or unreadable text,
/// which is what a daemon with nothing running publishes.
pub fn parse(json: &str) -> Vec<Caption> {
    serde_json::from_str::<Wire>(json)
        .map(|wire| wire.captions)
        .unwrap_or_default()
}

/// What the window shows.
#[derive(Debug, PartialEq, Eq)]
pub struct View {
    pub title: String,
    pub text: String,
    /// Bytes of `text` that are settled; the rest is a guess.
    pub stable: usize,
}

/// The caption to show: `preferred` when it is among them, else the graph
/// that has something to say, else the first. None when no graph is on.
/// A graph that has nothing yet shows why, when it has a reason.
pub fn view(captions: &[Caption], preferred: Option<&str>) -> Option<View> {
    let chosen = preferred
        .and_then(|id| captions.iter().find(|c| c.id == id))
        .or_else(|| captions.iter().find(|c| !c.text.is_empty()))
        .or_else(|| captions.first())?;
    let (text, stable) = if chosen.text.is_empty() {
        (chosen.message.clone(), 0)
    } else {
        (chosen.text.clone(), chosen.stable)
    };
    Some(View {
        title: chosen.name.clone(),
        text,
        stable,
    })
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
}
