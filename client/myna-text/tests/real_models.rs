//! The real models, where their files are at hand: `MYNA_TAGGER_MODEL`
//! names a model-disfluency-en directory and `ORT_DYLIB_PATH` an ONNX
//! Runtime; `MYNA_BERGAMOT_MODEL` an en-fr translation model and
//! `MYNA_BERGAMOT` the translator.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use myna_text::models::Manifest;
use myna_text::provider::Params;

#[test]
fn the_tagger_drops_fillers_and_keeps_what_was_meant() {
    let Ok(dir) = std::env::var("MYNA_TAGGER_MODEL") else {
        eprintln!("skipped: MYNA_TAGGER_MODEL is not set");
        return;
    };
    let manifest: Manifest = serde_json::from_str(
        r#"{"kind":"disfluency-tagger","id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]},"tau":0.9}"#,
    )
    .unwrap();
    let mut model = myna_text::tagger::build(Path::new(&dir), manifest).unwrap();
    let params = Params::from([("language".into(), "en".into())]);
    let run = |model: &mut Box<dyn myna_text::provider::Model>, text: &str| {
        model.run(text, &params, Instant::now()).unwrap().text
    };
    for (said, meant) in [
        (
            "I want the red, I mean the blue one.",
            "I want the blue one.",
        ),
        (
            "So, like, I was, you know, really tired.",
            "So, I was really tired.",
        ),
        (
            "The meeting is on Tuesday at three.",
            "The meeting is on Tuesday at three.",
        ),
        (
            "Hello, comma, world, smiley, thanks. Yeah.",
            "Hello, comma, world, smiley, thanks. Yeah.",
        ),
        (
            "I think, banana, we should go.",
            "I think, banana, we should go.",
        ),
        (
            "Hello world, open quote, hi, close quote, thanks.",
            "Hello world, open quote, hi, close quote, thanks.",
        ),
    ] {
        assert_eq!(run(&mut model, said), meant);
    }
    // Line breaks an earlier step wrote stay, whatever else is edited.
    for (said, meant) in [
        ("Hello\n\nMy name is James.", "Hello\n\nMy name is James."),
        ("Dear Sam,\nUm, thanks.", "Dear Sam,\nThanks."),
        ("\n\n", "\n\n"),
    ] {
        assert_eq!(run(&mut model, said), meant);
    }
    // 192 words: tagged in windows. v1 repairs little of a long made-up text
    // (it keeps "no" cues at tau 0.9), so only the windowing is checked: the
    // output is the input with words taken out; the unit tests count windows.
    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let colours = ["red", "green", "yellow", "black", "white", "orange"];
    let mut said = String::new();
    for i in 0..12 {
        let (d, c) = (days[i % 6], colours[(i + 2) % 6]);
        write!(
            said,
            "We can meet on {d}, no, {}. I want the {c}, I mean the {} one. ",
            days[(i + 3) % 6],
            colours[(i + 5) % 6]
        )
        .unwrap();
    }
    let out = run(&mut model, &said);
    let mut input = said.split_whitespace();
    assert!(
        out.split_whitespace().all(|w| input.any(|i| i == w)),
        "words were added or moved: {out}"
    );
}

#[test]
fn the_translator_translates_and_stays_up_between_calls() {
    let Ok(dir) = std::env::var("MYNA_BERGAMOT_MODEL") else {
        eprintln!("skipped: MYNA_BERGAMOT_MODEL is not set");
        return;
    };
    let manifest: Manifest = serde_json::from_str(
        r#"{"kind":"bergamot","id":"b","task":"text.translate","class":"translate","covers":{"language":["en"],"to":["fr"]},"config":"config.yml"}"#,
    )
    .unwrap();
    let mut model = myna_text::bergamot::build(Path::new(&dir), manifest).unwrap();
    let params = Params::new();
    let soon = || Instant::now() + std::time::Duration::from_secs(30);
    model.warm(&params, soon()).unwrap();
    let said = "Good morning, how are you?";
    assert_eq!(
        model.run(said, &params, soon()).unwrap().text,
        "Bonjour, comment allez-vous ?"
    );
    assert_eq!(
        model.run("Thank you.", &params, soon()).unwrap().text,
        "Merci."
    );
}
