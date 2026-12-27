//! Chinese script conversion: `OpenCC` dictionaries with Jieba segmentation,
//! so a character that reads two ways (`发` in `头发` and `出发`) and a
//! word that differs by region (`软件`, Taiwan `軟體`) come out right. The
//! dictionaries are built into the binary; the manifest only offers them.

use std::path::Path;
use std::time::Instant;

use myna_graphs::text_wire::Capability;
use opencc_jieba_rs::{OpenCC, OpenccConfig};

use crate::models::Manifest;
use crate::provider::{Model, Output, Params, Refused};

pub struct Opencc {
    capability: Capability,
    /// Loaded on the first warm or run.
    opencc: Option<OpenCC>,
}

impl std::fmt::Debug for Opencc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opencc").finish_non_exhaustive()
    }
}

pub fn build(_: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let targets = manifest
        .capability
        .covers
        .get("to")
        .cloned()
        .unwrap_or_default();
    if let Some(unknown) = targets.iter().find(|to| config(to).is_none()) {
        return Err(format!("no conversion to {unknown}"));
    }
    Ok(Box::new(Opencc {
        capability: manifest.capability,
        opencc: None,
    }))
}

/// The conversion that writes `to`, from Chinese in either script.
fn config(to: &str) -> Option<OpenccConfig> {
    match to {
        // Taiwan to Simplified also turns Taiwan words (`軟體`) into the
        // mainland ones, and leaves mainland Traditional alone.
        "zh-Hans" => Some(OpenccConfig::Tw2sp),
        "zh-Hant" => Some(OpenccConfig::S2t),
        "zh-Hant-TW" => Some(OpenccConfig::S2twp),
        "zh-Hant-HK" => Some(OpenccConfig::S2hk),
        _ => None,
    }
}

impl Model for Opencc {
    fn capability(&self) -> Capability {
        self.capability.clone()
    }

    fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
        self.opencc.get_or_insert_with(OpenCC::new);
        Ok(())
    }

    fn run(&mut self, text: &str, params: &Params, _: Instant) -> Result<Output, Refused> {
        let to = params.get("to").map(String::as_str).unwrap_or_default();
        let config = config(to).ok_or_else(|| Refused("no target script".into()))?;
        let opencc = self.opencc.get_or_insert_with(OpenCC::new);
        Ok(Output::text(
            opencc.convert_with_config(text, config, false),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(to: &[&str]) -> Manifest {
        let to = serde_json::to_string(to).unwrap();
        serde_json::from_str(&format!(
            r#"{{"kind":"opencc","id":"opencc","task":"text.script","class":"transcode","covers":{{"language":["zh"],"to":{to}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn a_character_with_two_readings_follows_its_word_and_regions_get_their_words() {
        let to = ["zh-Hans", "zh-Hant", "zh-Hant-TW"];
        let opencc = Opencc {
            capability: manifest(&to).capability,
            opencc: None,
        };
        assert!(format!("{opencc:?}").contains("Opencc"));
        let mut model = build(Path::new("."), manifest(&to)).unwrap();
        let mut convert = |text: &str, to: &str| {
            let params = Params::from([("to".into(), to.into())]);
            model.run(text, &params, Instant::now()).unwrap().text
        };
        assert_eq!(convert("我的头发", "zh-Hant"), "我的頭髮");
        assert_eq!(convert("我们出发", "zh-Hant"), "我們出發");
        assert_eq!(convert("软件", "zh-Hant-TW"), "軟體");
        assert_eq!(convert("軟體 ok", "zh-Hans"), "软件 ok");
    }

    fn model() -> Box<dyn Model> {
        let to = ["zh-Hans", "zh-Hant", "zh-Hant-TW", "zh-Hant-HK"];
        build(Path::new("."), manifest(&to)).unwrap()
    }

    fn convert(model: &mut dyn Model, text: &str, to: &str) -> String {
        let params = Params::from([("to".into(), to.into())]);
        model.run(text, &params, Instant::now()).unwrap().text
    }

    /// text-snap/evals/script/script-zh.md: every case holds, and a
    /// `known-miss` is still missed, so that a fix is noticed.
    #[test]
    fn every_case_in_the_script_eval_set_holds() {
        let set = include_str!("../../../text-snap/evals/script/script-zh.md");
        let mut model = model();
        let (mut failures, mut total) = (Vec::new(), 0);
        for block in set.split("```case\n").skip(1) {
            let body = block.split("\n```").next().unwrap_or_default();
            let field = |key: &str| {
                body.lines()
                    .find_map(|l| l.strip_prefix(&format!("{key}: ")))
                    .unwrap_or_else(|| panic!("no {key} in {body}"))
            };
            total += 1;
            let got = convert(model.as_mut(), field("prompt"), field("options"));
            let holds = got == field("golden");
            let known_miss = field("tags") == "known-miss";
            if holds == known_miss {
                failures.push(format!(
                    "{} [{}] {:?} to {}: {got:?}, golden {:?}",
                    field("id"),
                    field("tags"),
                    field("prompt"),
                    field("options"),
                    field("golden")
                ));
            }
        }
        assert!(total >= 100, "the eval set shrank to {total} cases");
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn breaks_and_empty_text_survive_and_a_long_text_is_fast() {
        let mut model = model();
        assert_eq!(
            convert(model.as_mut(), "你好\n谢谢", "zh-Hant"),
            "你好\n謝謝"
        );
        for text in ["", "   "] {
            assert_eq!(convert(model.as_mut(), text, "zh-Hant"), text);
        }
        let long = "我们出发去看头发。".repeat(20_000);
        let started = Instant::now();
        let out = convert(model.as_mut(), &long, "zh-Hant");
        assert_eq!(out.chars().count(), long.chars().count());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?} for {} bytes",
            started.elapsed(),
            long.len()
        );
    }

    #[test]
    fn a_target_it_cannot_write_is_no_model() {
        assert!(build(Path::new("."), manifest(&["zh-Hant", "zh-Latn"])).is_err());
    }
}
