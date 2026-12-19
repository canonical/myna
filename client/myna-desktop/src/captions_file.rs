//! Lays a caption's committed text out as the lines of its File outputs:
//! words as they are committed, a line per sentence.

/// Marks that close a sentence once whitespace follows.
const SPACED: [char; 4] = ['.', '?', '!', '…'];
/// Marks that close one at once, as Chinese and Japanese leave unspaced.
const FULL_WIDTH: [char; 3] = ['。', '？', '！'];

#[derive(Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent sentence-boundary punctuation state flags"
)]
pub struct Lines {
    /// The current line has text.
    open: bool,
    /// The last text closed a sentence the next piece may still continue
    /// ("3." then "5 metres").
    closed: bool,
    closed_full_width: bool,
    /// Whitespace seen since the last word, written only before the next.
    space: bool,
    /// Who is speaking, named at the start of each line; empty when unknown.
    speaker: String,
}

impl Lines {
    /// What to append to the file for `text`, the next committed piece.
    pub fn feed(&mut self, text: &str) -> String {
        let mut out = String::new();
        for c in text.chars() {
            let full = FULL_WIDTH.contains(&c);
            if (self.closed && c.is_whitespace()) || (self.closed_full_width && !full) {
                out.push_str(&self.end());
            }
            if c.is_whitespace() {
                self.space = self.open;
                continue;
            }
            if !self.open && !self.speaker.is_empty() {
                out.push_str(&self.speaker);
                out.push_str(": ");
            }
            if self.space {
                out.push(' ');
                self.space = false;
            }
            out.push(c);
            self.open = true;
            self.closed = SPACED.contains(&c) || full;
            self.closed_full_width = full;
        }
        out
    }

    /// `name` says what follows; the line break that ends the line in
    /// progress, if any.
    pub fn speaker(&mut self, name: &str) -> String {
        name.clone_into(&mut self.speaker);
        self.end()
    }

    /// The line break that ends the line in progress, if any.
    pub fn end(&mut self) -> String {
        let had = self.open;
        *self = Self {
            speaker: std::mem::take(&mut self.speaker),
            ..Self::default()
        };
        if had { "\n".into() } else { String::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lay(pieces: &[&str]) -> String {
        let mut lines = Lines::default();
        let mut out: String = pieces.iter().map(|p| lines.feed(p)).collect();
        out.push_str(&lines.end());
        out
    }

    #[test]
    fn pieces_join_verbatim_and_a_sentence_ends_its_line() {
        assert_eq!(
            lay(&[
                "Calisthen",
                "ics and",
                " found",
                "ation. Next",
                " one?",
                " Yes"
            ]),
            "Calisthenics and foundation.\nNext one?\nYes\n"
        );
    }

    #[test]
    fn several_sentences_in_a_piece_get_a_line_each() {
        assert_eq!(lay(&["A b. C d! E f."]), "A b.\nC d!\nE f.\n");
    }

    #[test]
    fn a_mark_waits_for_what_follows_it() {
        assert_eq!(
            lay(&["It is 3.", "5 metres. Done."]),
            "It is 3.5 metres.\nDone.\n"
        );
        assert_eq!(lay(&["End.", " Start"]), "End.\nStart\n");
    }

    #[test]
    fn full_width_marks_end_a_line_at_once() {
        assert_eq!(lay(&["你好。再见！"]), "你好。\n再见！\n");
    }

    #[test]
    fn whitespace_runs_collapse_and_lines_have_no_edges() {
        assert_eq!(lay(&["  a ", " ", " b  "]), "a b\n");
        assert_eq!(lay(&[]), "");
    }
}
