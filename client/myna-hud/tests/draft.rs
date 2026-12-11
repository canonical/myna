//! What the draft bubble says: the same rules as the GNOME extension's
//! `draftPlace.js`, and the same cases as its `draftPlace.test.js`.

use myna_hud::draft::{draft_end, draft_markup, DRAFT_LIMIT};

#[test]
fn nothing_to_show_is_empty() {
    assert_eq!(draft_markup("", "", DRAFT_LIMIT), "");
    assert_eq!(draft_markup(" ", "", DRAFT_LIMIT), "");
}

#[test]
fn settled_text_alone_is_plain() {
    assert_eq!(draft_markup("hello", "", DRAFT_LIMIT), "hello");
}

#[test]
fn the_guess_is_dimmed_after_the_settled_text() {
    assert_eq!(
        draft_markup("hello", "wor", DRAFT_LIMIT),
        "hello <span alpha=\"55%\">wor</span>"
    );
    assert_eq!(
        draft_markup("", "hel", DRAFT_LIMIT),
        "<span alpha=\"55%\">hel</span>"
    );
}

#[test]
fn markup_in_the_text_is_escaped() {
    assert_eq!(
        draft_markup("a < b & c", ">", DRAFT_LIMIT),
        "a &lt; b &amp; c <span alpha=\"55%\">&gt;</span>"
    );
}

#[test]
fn a_long_text_shows_its_end_cut_at_a_word() {
    assert_eq!(draft_end("one two", 20), "one two");
    assert_eq!(draft_end("one two three four", 10), "\u{2026}three four");
    assert_eq!(draft_end("one two three four", 8), "\u{2026}four");
    assert_eq!(draft_end("abcdefghij", 4), "\u{2026}ghij");
}

#[test]
fn long_drafts_keep_the_guess_dimmed() {
    assert_eq!(
        draft_markup("one two three", "four", 10),
        "\u{2026}three <span alpha=\"55%\">four</span>"
    );
}

#[test]
fn characters_count_not_bytes() {
    assert_eq!(draft_end("été été été", 7), "\u{2026}été été");
    assert_eq!(
        draft_markup("你好", "世界", DRAFT_LIMIT),
        "你好 <span alpha=\"55%\">世界</span>"
    );
}
