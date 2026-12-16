//! A tagger whose ONNX Runtime cannot be loaded refuses; the provider
//! stays up.

use std::path::Path;
use std::time::Instant;

use myna_text::models::Manifest;
use myna_text::provider::{Params, Refused};

#[test]
fn a_missing_onnx_runtime_is_a_refusal_and_a_model_missing_files_is_none() {
    let dir = std::env::temp_dir().join(format!("myna-text-noort-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = |extra: &str| -> Manifest {
        serde_json::from_str(&format!(
            r#"{{"kind":"disfluency-tagger","id":"t","task":"text.cleanup","class":"edit"{extra}}}"#
        ))
        .unwrap()
    };
    let build = |extra| myna_text::tagger::build(Path::new(&dir), manifest(extra));
    assert_eq!(
        build(r#","tau":0.9"#).err().as_deref(),
        Some("no tagger.onnx")
    );
    std::fs::write(dir.join("tagger.onnx"), "").unwrap();
    std::fs::write(dir.join("tokenizer.json"), "").unwrap();
    assert_eq!(build("").err().as_deref(), Some("no tau"));

    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: this binary has one test, with no other environment readers;
    // no library worker threads have been started yet.
    unsafe {
        std::env::set_var("ORT_DYLIB_PATH", dir.join("libonnxruntime.so"));
    };
    let mut model = build(r#","tau":0.9"#).unwrap();
    let ran = model.run("um hi", &Params::new(), Instant::now());
    assert_eq!(ran, Err(Refused("loading ONNX Runtime failed".into())));
    std::fs::remove_dir_all(&dir).unwrap();
}
