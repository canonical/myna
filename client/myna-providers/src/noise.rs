//! Words a model writes for the room: a lone "Mm", "Um", "Try", "\u{55ef}\u{3002}"
//! heard where nobody has spoken. Dictation and captions both hide them until
//! a voice has been heard.

/// Whether `text` is one short word or sound, the length a model hallucinates
/// from noise. Counts words and letters, so Chinese and Japanese, which
/// have no spaces, are one "word" of a few characters: a real answer there
/// is one such word too, which is why this is only for where no voice has
/// been heard.
pub fn lone_interjection(text: &str) -> bool {
    text.split_whitespace().count() < 2 && text.chars().filter(|c| c.is_alphanumeric()).count() <= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_sound_is_one_but_a_phrase_is_not() {
        for noise in ["Um.", "Mm", "Try", "\u{55ef}\u{3002}", " "] {
            assert!(lone_interjection(noise), "{noise:?}");
        }
        for speech in [
            "Yes please.",
            "Hello",
            "\u{4f60}\u{597d}\u{5417}\u{ff1f}\u{6211}\u{5f88}\u{597d}",
        ] {
            assert!(!lone_interjection(speech), "{speech:?}");
        }
    }
}
