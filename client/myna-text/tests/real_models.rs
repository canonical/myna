//! The real models, where their files are at hand: `MYNA_TAGGER_MODEL`
//! names a model-disfluency-en directory and `ORT_DYLIB_PATH` an ONNX
//! Runtime; `MYNA_BERGAMOT_MODEL` an en-fr translation model and
//! `MYNA_BERGAMOT` the translator.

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
    // 192 words: tagged in windows.
    let said = "We can meet on Monday, no, Tuesday. I want the red, I mean the blue one. ";
    let meant = "We can meet on Tuesday. I want the blue one. ";
    assert_eq!(
        run(&mut model, &said.repeat(12)),
        meant.repeat(12).trim_end()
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
