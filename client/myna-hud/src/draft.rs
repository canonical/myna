//! draft - what the draft bubble says, as the GNOME extension's
//! `draftPlace.js` has it. Std-only.

/// The most characters shown; a long dictation shows its end.
pub const DRAFT_LIMIT: usize = 600;

/// The furthest a cut looks for the next word: text with no space that
/// near (Chinese, Japanese, Thai) is cut where it must be.
pub const WORD_MAX: usize = 30;

/// The end of `text`, cut at a word and marked, when it is over `limit`.
pub fn draft_end(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    let start = count - limit;
    let after_space = text.chars().nth(start - 1) == Some(' ');
    let mut end = text.chars().skip(start);
    let space = end.clone().take(WORD_MAX).position(|c| c == ' ');
    if let (false, Some(space)) = (after_space, space) {
        end.by_ref().take(space + 1).for_each(drop);
    }
    std::iter::once('\u{2026}').chain(end).collect()
}

/// Pango markup for a draft: the settled text, then the recogniser's
/// current guess dimmed. Empty when there is nothing to show.
pub fn draft_markup(stable: &str, tail: &str, limit: usize) -> String {
    use std::fmt::Write as _;
    let joined = if stable.is_empty() || tail.is_empty() {
        format!("{stable}{tail}")
    } else {
        format!("{stable} {tail}")
    };
    if joined.trim().is_empty() {
        return String::new();
    }
    let shown: Vec<char> = draft_end(&joined, limit).chars().collect();
    let guess = tail.chars().count().min(shown.len());
    let (settled, dimmed) = shown.split_at(shown.len() - guess);
    let mut markup = escape(settled);
    if !dimmed.is_empty() {
        let _written = write!(markup, "<span alpha=\"55%\">{}</span>", escape(dimmed));
    }
    markup
}

fn escape(text: &[char]) -> String {
    let mut out = String::with_capacity(text.len());
    for &c in text {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}
