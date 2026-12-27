//! What `IBus` clients and its daemon need that no other framework does:
//! commits cut for XIM, and claiming the global engine back.

use unicode_segmentation::UnicodeSegmentation;

use super::{ENGINE_NAME, SWITCHES};

/// The client string of GNOME Shell's input context, through which every
/// application on GNOME Wayland is focused. libibus 1.5.33 and 1.5.34 hand it
/// a preedit attribute list GJS frees twice, which crashes the Shell (#18), so
/// its preedit goes out with no attributes.
pub(super) const SHELL_CLIENT: &str = "gnome-shell";

/// The client string of ibus-x11's input contexts: X11 applications that take
/// text over XIM, Wine among them (#73).
pub(super) const XIM_CLIENT: &str = "xim";

/// The most UTF-16 units one commit to an XIM client carries. Wine hands each
/// commit to the application as one IME result string, and Windows
/// applications read it into fixed buffers: Qt's holds 256 units and drops
/// the rest without error. One unit short leaves room for a terminator.
pub(super) const XIM_COMMIT_UNITS: usize = 255;

/// `text` in pieces of at most `limit` UTF-16 units (at least 2, the width of
/// the widest character), each ending after its last whitespace when it has
/// one, so no word is split across commits, and otherwise at a grapheme
/// boundary, so no combining mark, joined emoji or flag is. A single grapheme
/// longer than the limit is cut between characters, never inside one.
pub(super) fn commit_pieces(text: &str, limit: usize) -> Vec<&str> {
    let limit = limit.max(2);
    let mut pieces = Vec::new();
    let mut rest = text;
    while rest.encode_utf16().count() > limit {
        let mut units = 0;
        let mut cut = 0;
        let mut after_space = None;
        for (i, grapheme) in rest.grapheme_indices(true) {
            units += grapheme.encode_utf16().count();
            if units > limit {
                break;
            }
            cut = i + grapheme.len();
            if grapheme.ends_with(char::is_whitespace) {
                after_space = Some(cut);
            }
        }
        let cut = match after_space {
            Some(cut) => cut,
            None if cut > 0 => cut,
            None => whole_characters(rest, limit),
        };
        let (head, tail) = rest.split_at(cut);
        pieces.push(head);
        rest = tail;
    }
    pieces.push(rest);
    pieces
}

/// The byte length of the longest start of `text` that fits `limit` UTF-16
/// units, at least one character.
fn whole_characters(text: &str, limit: usize) -> usize {
    let mut units = 0;
    let mut end = 0;
    for (i, c) in text.char_indices() {
        units += c.len_utf16();
        if units > limit {
            break;
        }
        end = i + c.len_utf8();
    }
    end.max(text.chars().next().map_or(0, char::len_utf8))
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Switched<'a> {
    Answered,
    /// The daemon failed it; `before` was global before the press.
    Failed {
        before: Option<&'a str>,
    },
}

/// Whether an acquire switches to our engine again, its `switch`th switch
/// (from 1) having left `now` global. Before capture starts the taker is
/// nearly always GNOME Shell re-applying its source to a new `IBus` daemon, so
/// the engine is claimed back, once: an engine that keeps taking it wins. A
/// failed switch counts only when another engine became global since, which
/// is how the daemon cancels a switch for a newer one.
pub(super) fn reclaims(switch: u32, switched: Switched<'_>, now: Option<&str>) -> bool {
    let Some(now) = now.filter(|now| !now.is_empty() && *now != ENGINE_NAME) else {
        return false;
    };
    switch < SWITCHES
        && match switched {
            Switched::Answered => true,
            Switched::Failed { before } => before != Some(now),
        }
}
