//! "thumbs up emoji" as the emoji. Only a known name followed by the word
//! "emoji" is one.

use super::{joined, splice, tokens, Change, Tok};

const EMOJI: &[(&str, &str)] = &[
    ("angry", "😠"),
    ("beer", "🍺"),
    ("birthday cake", "🎂"),
    ("broken heart", "💔"),
    ("cake", "🍰"),
    ("check mark", "✅"),
    ("clap", "👏"),
    ("clapping", "👏"),
    ("clapping hands", "👏"),
    ("coffee", "☕"),
    ("confused", "😕"),
    ("cool", "😎"),
    ("cross mark", "❌"),
    ("crossed fingers", "🤞"),
    ("crying", "😢"),
    ("crying laughing", "😂"),
    ("eyes", "👀"),
    ("face palm", "🤦"),
    ("facepalm", "🤦"),
    ("fire", "🔥"),
    ("flexed biceps", "💪"),
    ("grinning", "😀"),
    ("happy", "😊"),
    ("heart", "❤️"),
    ("heart eyes", "😍"),
    ("hundred", "💯"),
    ("joy", "😂"),
    ("kiss", "😘"),
    ("laughing", "😂"),
    ("light bulb", "💡"),
    ("muscle", "💪"),
    ("ok hand", "👌"),
    ("okay hand", "👌"),
    ("party", "🎉"),
    ("party popper", "🎉"),
    ("pizza", "🍕"),
    ("pray", "🙏"),
    ("praying hands", "🙏"),
    ("question mark", "❓"),
    ("rain", "🌧️"),
    ("red heart", "❤️"),
    ("rocket", "🚀"),
    ("rolling eyes", "🙄"),
    ("sad", "😞"),
    ("sad face", "😞"),
    ("shrug", "🤷"),
    ("skull", "💀"),
    ("smile", "🙂"),
    ("smiley", "🙂"),
    ("smiley face", "🙂"),
    ("smiling face", "🙂"),
    ("sparkles", "✨"),
    ("star", "⭐"),
    ("sun", "☀️"),
    ("sunglasses", "😎"),
    ("surprised", "😮"),
    ("sweat smile", "😅"),
    ("tada", "🎉"),
    ("thinking", "🤔"),
    ("thinking face", "🤔"),
    ("thumbs down", "👎"),
    ("thumbs up", "👍"),
    ("tick", "✅"),
    ("warning", "⚠️"),
    ("wave", "👋"),
    ("waving hand", "👋"),
    ("wink", "😉"),
    ("winking face", "😉"),
];

/// The longest known name ending just before the "emoji" at `at`.
fn named(toks: &[Tok<'_>], at: usize, floor: usize) -> Option<Change> {
    (1..=3.min(at - floor)).rev().find_map(|len| {
        let from = at - len;
        if !(from..at).all(|i| joined(toks, i)) {
            return None;
        }
        let words: Vec<&str> = toks
            .get(from..at)
            .unwrap_or_default()
            .iter()
            .map(|t| t.key.as_str())
            .collect();
        let name = words.join(" ").replace('-', " ");
        let (_, emoji) = EMOJI.iter().find(|(known, _)| *known == name)?;
        Some(Change {
            from,
            len: len + 1,
            word: (*emoji).to_owned(),
        })
    })
}

pub(super) fn apply(text: &str) -> String {
    let toks = tokens(text);
    let mut changes: Vec<Change> = Vec::new();
    for (at, tok) in toks.iter().enumerate() {
        if tok.key == "emoji" {
            let floor = changes.last().map_or(0, |c| c.from + c.len);
            changes.extend(named(&toks, at, floor));
        }
    }
    splice(text, &toks, changes)
}

#[cfg(test)]
mod tests {
    use super::apply;

    #[test]
    fn a_named_emoji_replaces_its_name() {
        for (said, typed) in [
            ("Great job, thumbs up emoji.", "Great job, 👍."),
            ("Heart eyes emoji fire emoji", "😍 🔥"),
            ("Thumbs-up emoji!", "👍!"),
            ("I love it red heart emoji", "I love it ❤️"),
        ] {
            assert_eq!(apply(said), typed, "{said}");
        }
    }

    #[test]
    fn without_the_word_or_a_known_name_nothing_changes() {
        for said in [
            "Give it a thumbs up.",
            "Which emoji do you mean?",
            "The fire, emoji aside, was real.",
            "Send me an emoji",
        ] {
            assert_eq!(apply(said), said);
        }
    }
}
