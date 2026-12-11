//! How pieces of dictated text join: like the words they are.

/// Add committed text to `pending`. Segments that carry their own leading
/// space join verbatim (contract I2); others get one where [`continues_after`]
/// says words meet, never a double space and never before a full stop.
pub fn append(pending: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if pending
        .chars()
        .next_back()
        .is_some_and(|before| continues_after(before, text))
    {
        pending.push(' ');
    }
    pending.push_str(text);
}

/// Whether `text` dictated after `before` needs a space between them. Not
/// at the start of a line or after an opening bracket, not before closing
/// punctuation, and not next to scripts written without spaces.
pub fn continues_after(before: char, text: &str) -> bool {
    let Some(first) = text.chars().next() else {
        return false;
    };
    !before.is_whitespace()
        && !first.is_whitespace()
        && !matches!(
            before,
            '(' | '[' | '{' | '\u{201C}' | '\u{2018}' | '\u{AB}' | '\u{BF}' | '\u{A1}'
        )
        && !matches!(
            first,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\u{2026}'
        )
        && !written_without_spaces(before)
        && !written_without_spaces(first)
}

/// Chinese, Japanese and Thai characters, and the CJK punctuation and
/// full-width forms that go with them.
fn written_without_spaces(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0E00..=0x0E7F
            | 0x3000..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_appended_leaves_no_space_behind() {
        let mut text = "One.".to_owned();
        append(&mut text, "");
        assert_eq!(text, "One.");
        append(&mut text, "Two.");
        assert_eq!(text, "One. Two.");
    }

    /// Pieces meet like words: a space between words, none before a mark a
    /// later piece closes the sentence with, none beside Chinese, and a
    /// piece that brings its own space keeps it.
    #[test]
    fn pieces_join_like_the_words_they_are() {
        let joined = |pieces: &[&str]| {
            let mut text = String::new();
            for piece in pieces {
                append(&mut text, piece);
            }
            text
        };
        assert_eq!(joined(&["out of class", "."]), "out of class.");
        assert_eq!(
            joined(&["each other", ", to empathize"]),
            "each other, to empathize"
        );
        assert_eq!(
            joined(&["each other", "to empathize"]),
            "each other to empathize"
        );
        assert_eq!(joined(&["each other", " to"]), "each other to");
        assert_eq!(joined(&["你好", "世界"]), "你好世界");
        assert_eq!(joined(&["said (", "quietly"]), "said (quietly");
    }
}
