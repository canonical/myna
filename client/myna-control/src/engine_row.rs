//! "Runs on": the words and the arithmetic of a setup's engine choice. GTK
//! lives in `graph_editor_ui.rs`.

use myna_core::capabilities::PairMemory;
use myna_graphs::engines::{ModelEngines, Short};
use myna_graphs::graphs::Graph;

use crate::graphs_view::{bytes, name};

/// The engines of the model `provider`, when it offers a choice; none otherwise,
/// and then nothing about engines is shown.
pub fn offered<'a>(all: &'a [ModelEngines], provider: Option<&str>) -> Option<&'a ModelEngines> {
    let provider = provider?;
    all.iter().find(|e| e.provider == provider)
}

/// What the daemon's `ModelEngines` holds, or nothing when it is absent or
/// unreadable.
pub fn parse(json: Option<&str>) -> Vec<ModelEngines> {
    json.filter(|json| !json.is_empty())
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// The words for an engine: `cpu`, `gpu`, `npu`.
pub fn engine_label(engine: &str) -> String {
    match engine {
        "cpu" => gettextrs::gettext("CPU"),
        "gpu" => gettextrs::gettext("GPU"),
        // TRANSLATORS: Neural processing unit, the AI chip of some laptops.
        "npu" => gettextrs::gettext("NPU"),
        other => other.to_uppercase(),
    }
}

/// The names of the other setups that run the same copy as `this`: the same
/// model on the same engine.
pub fn sharers(
    graphs: &[Graph],
    this: &Graph,
    provider_of: &dyn Fn(&Graph) -> Option<String>,
    engines: &ModelEngines,
) -> Vec<String> {
    let engine_of = |graph: &Graph| engines.effective(graph.model.engine.as_deref());
    let mine = (provider_of(this), engine_of(this));
    graphs
        .iter()
        .filter(|g| g.id != this.id && (provider_of(g), engine_of(g)) == mine)
        .map(name)
        .collect()
}

/// What a copy on `engine` costs, and who shares it.
pub fn memory_line(
    model: &str,
    engine: &str,
    cost: Option<PairMemory>,
    sharers: &[String],
) -> String {
    let on = engine_label(engine);
    let held = match cost {
        Some(c) if c.vram > 0 => {
            // TRANSLATORS: {model} on {engine}: what it holds. {video} and {ram} are sizes such as "3.5 GB".
            let frame = gettextrs::gettext(
                "{model} on {engine}: about {video} of video memory and {ram} of memory.",
            );
            frame
                .replace("{video}", &bytes(c.vram))
                .replace("{ram}", &bytes(c.ram))
        }
        Some(c) => {
            // TRANSLATORS: {model} on {engine}: what it holds. {ram} is a size such as "0.5 GB".
            let frame = gettextrs::gettext("{model} on {engine}: about {ram} of memory.");
            frame.replace("{ram}", &bytes(c.ram))
        }
        None => {
            // TRANSLATORS: {model} on {engine}, whose memory nobody has measured.
            gettextrs::gettext("{model} on {engine}.")
        }
    }
    .replace("{model}", model)
    .replace("{engine}", &on);
    if sharers.is_empty() {
        return held;
    }
    // TRANSLATORS: {setups} lists the other setups that use the same loaded copy.
    let shared =
        gettextrs::gettext("Shared with {setups}.").replace("{setups}", &sharers.join(", "));
    format!("{held} {shared}")
}

/// The warning for a copy that will not fit, or none.
pub fn warning(short: Short, engines: &ModelEngines) -> Option<String> {
    let free = |key: &str| engines.free.get(key).copied().map(bytes);
    let mut parts = Vec::new();
    if short.vram {
        // TRANSLATORS: {free} is what is left, such as "2.0 GB".
        let frame = gettextrs::gettext("Not enough video memory: {free} free.");
        parts.push(frame.replace("{free}", &free("vram")?));
    }
    if short.ram {
        // TRANSLATORS: {free} is what is left, such as "1.0 GB".
        let frame = gettextrs::gettext("Not enough memory: {free} free.");
        parts.push(frame.replace("{free}", &free("ram")?));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::graphs::{Graph, Model};

    const GB: u64 = 1 << 30;

    fn engines() -> ModelEngines {
        ModelEngines {
            provider: "myna-parakeet".into(),
            models: vec!["p@gpu".into(), "p@cpu".into()],
            memory: [(
                "p@gpu".to_owned(),
                PairMemory {
                    ram: GB,
                    vram: 3 * GB,
                    loaded: false,
                },
            )]
            .into(),
            free: [("ram".to_owned(), 8 * GB), ("vram".to_owned(), 2 * GB)].into(),
        }
    }

    fn setup(id: &str, engine: Option<&str>) -> Graph {
        Graph {
            model: Model {
                provider: Some("myna-parakeet".into()),
                engine: engine.map(str::to_owned),
            },
            ..Graph::new(id, id, vec![])
        }
    }

    #[test]
    fn the_property_reads_as_the_models_with_a_choice_or_nothing() {
        let json = serde_json::to_string(&[engines()]).unwrap();
        assert_eq!(parse(Some(&json)), [engines()]);
        assert_eq!(parse(Some("")), <[ModelEngines; 0]>::default());
        assert_eq!(parse(Some("not json")), <[ModelEngines; 0]>::default());
        assert_eq!(parse(None), <[ModelEngines; 0]>::default());
    }

    #[test]
    fn only_a_model_with_a_choice_has_a_row() {
        let all = [engines()];
        assert!(offered(&all, Some("myna-parakeet")).is_some());
        assert!(offered(&all, Some("myna-funasr")).is_none());
        assert!(offered(&all, None).is_none());
    }

    #[test]
    fn setups_on_the_same_engine_share_a_copy_whether_it_is_chosen_or_the_default() {
        let all = engines();
        let provider = |g: &Graph| g.model.provider.clone();
        let (a, b, c) = (
            setup("a", None),
            setup("b", Some("gpu")),
            setup("c", Some("cpu")),
        );
        let graphs = [a.clone(), b, c];
        assert_eq!(sharers(&graphs, &a, &provider, &all), ["b"]);
        assert_eq!(
            sharers(&graphs, &graphs[2], &provider, &all),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_line_names_the_model_the_engine_the_cost_and_who_shares() {
        let line = memory_line(
            "Parakeet",
            "gpu",
            engines().cost("gpu"),
            &["Captions".to_owned()],
        );
        assert_eq!(
            line,
            "Parakeet on GPU: about 3.2 GB of video memory and 1.1 GB of memory. Shared with Captions."
        );
        let cpu = memory_line(
            "Whisper",
            "cpu",
            Some(PairMemory {
                ram: 483_183_820,
                vram: 0,
                loaded: false,
            }),
            &[],
        );
        assert_eq!(cpu, "Whisper on CPU: about 483 MB of memory.");
        assert_eq!(memory_line("X", "cpu", None, &[]), "X on CPU.");
    }

    #[test]
    fn a_copy_that_will_not_fit_says_what_is_short() {
        let all = engines();
        assert_eq!(
            warning(all.short_of("gpu"), &all).as_deref(),
            Some("Not enough video memory: 2.1 GB free.")
        );
        assert_eq!(warning(Short::default(), &all), None);
    }
}
