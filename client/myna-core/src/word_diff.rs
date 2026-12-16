//! A word-level difference between two texts, for showing what a step or the
//! whole chain changed. Words and punctuation marks are the units; scripts
//! written without spaces (Han, kana, Thai, Lao, Khmer, Myanmar) are compared
//! character by character. Whitespace travels with the unit it leads, so the
//! pieces that are not removed read back as exactly the new text.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Same,
    Removed,
    Added,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub op: Op,
    /// The unit with the whitespace before it.
    pub text: String,
}

/// A run of removed and added text between two stretches both texts share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub removed: String,
    pub added: String,
}

/// Beyond this many comparisons the middle of the texts is shown replaced
/// whole rather than matched, which keeps the cost bounded.
const BUDGET: usize = 16_000_000;

/// A token: the whitespace before it, and the unit itself.
struct Token<'a> {
    lead: &'a str,
    word: &'a str,
}

pub(crate) fn spaceless(c: char) -> bool {
    matches!(u32::from(c),
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF
        | 0x2E80..=0x2FDF | 0x3005..=0x3007 | 0x3040..=0x30FF
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        | 0x20000..=0x2FA1F | 0x31F0..=0x31FF)
}

fn tokens(text: &str) -> (Vec<Token<'_>>, &str) {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        let body = rest.trim_start();
        let lead = rest.get(..rest.len() - body.len()).unwrap_or_default();
        let Some(first) = body.chars().next() else {
            return (out, lead);
        };
        let mut end = first.len_utf8();
        if first.is_alphanumeric() && !spaceless(first) {
            let mut chars = body
                .get(end..)
                .unwrap_or_default()
                .char_indices()
                .peekable();
            while let Some((at, c)) = chars.next() {
                let inner = matches!(c, '\'' | '\u{2019}' | '-')
                    && chars.peek().is_some_and(|(_, n)| n.is_alphanumeric());
                if (c.is_alphanumeric() && !spaceless(c)) || inner {
                    end = first.len_utf8() + at + c.len_utf8();
                } else {
                    break;
                }
            }
        }
        out.push(Token {
            lead,
            word: body.get(..end).unwrap_or_default(),
        });
        rest = body.get(end..).unwrap_or_default();
    }
}

/// What turns `from` into `to`, as pieces in reading order.
#[expect(
    clippy::many_single_char_names,
    reason = "standard LCS dynamic-programming indices (a, b, n, m, i, j, t)"
)]
pub fn diff(from: &str, to: &str) -> Vec<Piece> {
    let (a, _) = tokens(from);
    let (b, tail) = tokens(to);
    let same = |i: usize, j: usize| {
        a.get(i)
            .zip(b.get(j))
            .is_some_and(|(ta, tb)| ta.word == tb.word)
    };
    let (mut head, mut end_a, mut end_b) = (0, a.len(), b.len());
    while head < end_a && head < end_b && same(head, head) {
        head += 1;
    }
    while end_a > head && end_b > head && same(end_a - 1, end_b - 1) {
        end_a -= 1;
        end_b -= 1;
    }
    let (n, m) = (end_a - head, end_b - head);
    // keep[i][j]: longest common run of a[head+i..] and b[head+j..].
    let table = (n * m <= BUDGET).then(|| {
        let mut t = vec![0u32; (n + 1) * (m + 1)];
        let at = |tbl: &[u32], idx: usize| tbl.get(idx).copied().unwrap_or(0);
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                let val = if same(head + i, head + j) {
                    at(&t, (i + 1) * (m + 1) + j + 1) + 1
                } else {
                    at(&t, (i + 1) * (m + 1) + j).max(at(&t, i * (m + 1) + j + 1))
                };
                if let Some(cell) = t.get_mut(i * (m + 1) + j) {
                    *cell = val;
                }
            }
        }
        t
    });
    let mut pieces: Vec<Piece> = Vec::new();
    let mut push = |op: Op, token: &Token| {
        let text = format!("{}{}", token.lead, token.word);
        match pieces.last_mut() {
            Some(last) if last.op == op => last.text.push_str(&text),
            _ => pieces.push(Piece { op, text }),
        }
    };
    for token in b.get(..head).unwrap_or_default() {
        push(Op::Same, token);
    }
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        let step = match &table {
            _ if i < n && j < m && same(head + i, head + j) => Op::Same,
            Some(t)
                if i < n
                    && (j == m
                        || t.get((i + 1) * (m + 1) + j).copied().unwrap_or(0)
                            >= t.get(i * (m + 1) + j + 1).copied().unwrap_or(0)) =>
            {
                Op::Removed
            }
            None if i < n => Op::Removed,
            _ => Op::Added,
        };
        match step {
            Op::Same => {
                if let Some(tok) = b.get(head + j) {
                    push(Op::Same, tok);
                }
                i += 1;
                j += 1;
            }
            Op::Removed => {
                if let Some(tok) = a.get(head + i) {
                    push(Op::Removed, tok);
                }
                i += 1;
            }
            Op::Added => {
                if let Some(tok) = b.get(head + j) {
                    push(Op::Added, tok);
                }
                j += 1;
            }
        }
    }
    for token in b.get(end_b..).unwrap_or_default() {
        push(Op::Same, token);
    }
    if !tail.is_empty() {
        match pieces.last_mut() {
            Some(last) if last.op == Op::Same => last.text.push_str(tail),
            _ => pieces.push(Piece {
                op: Op::Same,
                text: tail.to_owned(),
            }),
        }
    }
    pieces
}

/// The runs of change in `pieces`, whitespace at their edges trimmed.
pub fn changes(pieces: &[Piece]) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    let mut current: Option<Change> = None;
    for piece in pieces {
        if piece.op == Op::Same {
            if let Some(change) = current.take() {
                out.push(change);
            }
            continue;
        }
        let change = current.get_or_insert_with(Change::default);
        let side = if piece.op == Op::Removed {
            &mut change.removed
        } else {
            &mut change.added
        };
        side.push_str(&piece.text);
    }
    if let Some(change) = current {
        out.push(change);
    }
    for change in &mut out {
        change.removed = change.removed.trim().to_owned();
        change.added = change.added.trim().to_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(from: &str, to: &str) -> Vec<(Op, String)> {
        diff(from, to).into_iter().map(|p| (p.op, p.text)).collect()
    }

    fn kept(pieces: &[Piece]) -> String {
        pieces
            .iter()
            .filter(|p| p.op != Op::Removed)
            .map(|p| p.text.as_str())
            .collect()
    }

    fn was(pieces: &[Piece]) -> String {
        pieces
            .iter()
            .filter(|p| p.op != Op::Added)
            .map(|p| p.text.as_str())
            .collect()
    }

    #[test]
    fn equal_texts_are_one_unchanged_piece() {
        assert_eq!(ops("a b.", "a b."), [(Op::Same, "a b.".into())]);
        assert_eq!(diff("", ""), <[Piece; 0]>::default());
        assert_eq!(changes(&diff("a b.", "a b.")), <[Change; 0]>::default());
    }

    #[test]
    fn a_removed_phrase_is_marked_and_the_rest_kept() {
        let pieces = diff(
            "gets bad. sorry, scratch that. so good",
            "gets bad. so good",
        );
        assert_eq!(kept(&pieces), "gets bad. so good");
        assert_eq!(
            changes(&pieces),
            [Change {
                removed: "sorry, scratch that.".into(),
                added: String::new()
            }]
        );
    }

    #[test]
    fn a_replaced_word_is_a_removal_and_an_addition() {
        let pieces = diff("um we need twenty five", "We need 25");
        assert_eq!(kept(&pieces), "We need 25");
        assert_eq!(was(&pieces), "um we need twenty five");
        let c = changes(&pieces);
        assert_eq!(c.len(), 2);
        assert_eq!(
            (c[0].removed.as_str(), c[0].added.as_str()),
            ("um we", "We")
        );
        assert_eq!(
            (c[1].removed.as_str(), c[1].added.as_str()),
            ("twenty five", "25")
        );
    }

    #[test]
    fn punctuation_is_its_own_unit() {
        let pieces = diff("hello world", "hello, world.");
        assert_eq!(
            ops("hello world", "hello, world."),
            [
                (Op::Same, "hello".into()),
                (Op::Added, ",".into()),
                (Op::Same, " world".into()),
                (Op::Added, ".".into()),
            ]
        );
        assert_eq!(kept(&pieces), "hello, world.");
    }

    #[test]
    fn contractions_stay_whole() {
        let c = changes(&diff("it's fine", "it is fine"));
        assert_eq!(
            c,
            [Change {
                removed: "it's".into(),
                added: "it is".into()
            }]
        );
    }

    #[test]
    fn whitespace_is_kept_faithfully() {
        let to = "Dear Sam,\n\nThanks  a lot ";
        let pieces = diff("dear sam comma thanks a lot", to);
        assert_eq!(kept(&pieces), to);
    }

    #[test]
    fn unspaced_scripts_diff_by_character() {
        let pieces = diff("今日は天気がいいです", "今日は天気がよいです。");
        assert_eq!(kept(&pieces), "今日は天気がよいです。");
        assert_eq!(was(&pieces), "今日は天気がいいです");
        assert_eq!(
            changes(&pieces),
            [
                Change {
                    removed: "い".into(),
                    added: "よ".into()
                },
                Change {
                    removed: String::new(),
                    added: "。".into()
                }
            ]
        );
    }

    #[test]
    fn a_spaced_script_next_to_han_still_diffs_by_word() {
        let c = changes(&diff("안녕하세요 세계", "안녕하세요 여러분"));
        assert_eq!(c[0].removed, "세계");
        assert_eq!(c[0].added, "여러분");
    }

    #[test]
    fn right_to_left_text_diffs_in_logical_order() {
        let pieces = diff("مرحبا بالعالم الجميل", "مرحبا بالعالم.");
        assert_eq!(kept(&pieces), "مرحبا بالعالم.");
        let c = changes(&pieces);
        assert_eq!(c[0].removed, "الجميل");
        assert_eq!(c[0].added, ".");
        let c = changes(&diff("שלום עולם יפה", "שלום יפה"));
        assert_eq!(
            c,
            [Change {
                removed: "עולם".into(),
                added: String::new()
            }]
        );
    }

    fn longest_common(a: &[&str], b: &[&str]) -> usize {
        let mut t = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                t[i][j] = if a[i] == b[j] {
                    t[i + 1][j + 1] + 1
                } else {
                    t[i + 1][j].max(t[i][j + 1])
                };
            }
        }
        t[0][0]
    }

    #[test]
    fn a_diff_keeps_the_most_words_both_texts_share_and_loses_nothing() {
        let vocabulary = ["a", "b", "c", "d"];
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        for _ in 0..400 {
            let mut draw = || -> Vec<&str> {
                (0..next(9))
                    .map(|_| vocabulary[usize::try_from(next(4)).unwrap()])
                    .collect()
            };
            let (from, to) = (draw(), draw());
            let (from_text, to_text) = (from.join(" "), to.join(" "));
            let pieces = diff(&from_text, &to_text);
            let context = format!("{from_text:?} -> {to_text:?}: {pieces:?}");
            assert_eq!(kept(&pieces), to_text, "{context}");
            let was_words: Vec<&str> = pieces
                .iter()
                .filter(|p| p.op != Op::Added)
                .flat_map(|p| p.text.split_whitespace())
                .collect();
            assert_eq!(was_words, from, "{context}");
            let same: usize = pieces
                .iter()
                .filter(|p| p.op == Op::Same)
                .map(|p| p.text.split_whitespace().count())
                .sum();
            assert_eq!(same, longest_common(&from, &to), "{context}");
            assert!(
                pieces.windows(2).all(|w| w[0].op != w[1].op),
                "runs are merged: {context}"
            );
        }
    }

    #[test]
    fn punctuation_splits_the_word_that_follows_it() {
        assert_eq!(
            ops("a,b", "a,c"),
            [
                (Op::Same, "a,".into()),
                (Op::Removed, "b".into()),
                (Op::Added, "c".into())
            ]
        );
    }

    #[test]
    fn trailing_whitespace_joins_the_unchanged_run_before_it() {
        assert_eq!(ops("a b ", "a b "), [(Op::Same, "a b ".into())]);
        assert_eq!(
            ops("a x ", "a y\n"),
            [
                (Op::Same, "a".into()),
                (Op::Removed, " x".into()),
                (Op::Added, " y".into()),
                (Op::Same, "\n".into())
            ]
        );
        assert_eq!(ops("a x", "a x\n"), [(Op::Same, "a x\n".into())]);
    }

    #[test]
    fn a_text_against_nothing_is_wholly_removed_or_added() {
        assert_eq!(ops("a b", ""), [(Op::Removed, "a b".into())]);
        assert_eq!(ops("", "a b"), [(Op::Added, "a b".into())]);
        assert_eq!(
            ops("x a", "a y"),
            [
                (Op::Removed, "x".into()),
                (Op::Same, "a".into()),
                (Op::Added, " y".into())
            ]
        );
    }

    #[test]
    fn a_huge_difference_still_returns_in_bounded_time() {
        use std::fmt::Write as _;
        let a = (0..20_000).fold(String::new(), |mut s, i| {
            write!(s, "a{i} ").unwrap();
            s
        });
        let b = (0..20_000).fold(String::new(), |mut s, i| {
            write!(s, "b{i} ").unwrap();
            s
        });
        let started = std::time::Instant::now();
        let pieces = diff(&a, &b);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(kept(&pieces), b);
        assert_eq!(was(&pieces), a.trim_end().to_owned() + " ");

        let (a, b) = (format!("start {a}end"), format!("start {b}end"));
        let pieces = diff(&a, &b);
        assert_eq!(kept(&pieces), b);
        assert_eq!(
            pieces.first().map(|p| (p.op, p.text.as_str())),
            Some((Op::Same, "start"))
        );
        assert_eq!(
            pieces.last().map(|p| (p.op, p.text.as_str())),
            Some((Op::Same, " end"))
        );
    }
}
