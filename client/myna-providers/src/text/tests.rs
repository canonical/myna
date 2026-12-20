use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use myna_graphs::graphs::{Graph, GraphStep};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::*;

fn two_cleanup_models() -> Catalog {
    let mut catalog = Catalog::default();
    for id in ["a", "b"] {
        let cap = myna_graphs::text_wire::Capability {
            id: id.into(),
            task: "text.cleanup".into(),
            class: "edit".into(),
            covers: BTreeMap::from([("language".to_owned(), vec!["en".to_owned()])]),
            ..Default::default()
        };
        catalog.add(std::path::Path::new("/none"), &cap);
    }
    catalog
}

#[test]
fn a_step_that_names_an_installed_model_leaves_only_it_to_run_and_a_gone_one_changes_nothing() {
    let catalog = two_cleanup_models();
    let graph = |model: Option<&str>| {
        let step = GraphStep::new("text.cleanup");
        let step = model.map_or(step.clone(), |m| step.with("model", m));
        Graph::new("g", "G", vec![step])
    };
    let installed = |g: &Graph| -> Vec<bool> {
        preferring(g, &catalog)
            .iter()
            .map(|i| i.installed)
            .collect()
    };
    assert_eq!(installed(&graph(None)), [true, true]);
    assert_eq!(installed(&graph(Some("b"))), [false, true]);
    assert_eq!(installed(&graph(Some("a"))), [true, false]);
    assert_eq!(installed(&graph(Some("gone"))), [true, true]);
    let mut off = graph(Some("b"));
    off.steps[0].on = false;
    assert_eq!(installed(&off), [true, true]);
}

/// A provider of one English cleanup model that answers every run with
/// `answer`, and counts the runs.
fn provider(
    name: &str,
    answer: &'static str,
) -> (PathBuf, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let dir = std::env::temp_dir().join(format!("myna-providers-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&runs);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let reply = if line.contains("capabilities") {
                r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
            } else {
                counted.fetch_add(1, Ordering::SeqCst);
                serde_json::json!({ "text": answer }).to_string()
            };
            write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    (path, runs)
}

async fn found(socket: PathBuf) -> Catalog {
    scan(&[Source {
        provider: "p".into(),
        socket,
        voice: false,
    }])
    .await
}

fn cleanup_graph() -> Graph {
    Graph::new("g", "G", vec![GraphStep::new("text.cleanup")])
}

/// What a command line sees of a graph: text in, text and a trace out, with
/// no desktop session anywhere.
#[tokio::test]
async fn a_graph_runs_headless_on_text_and_the_trace_says_what_ran() {
    let (socket, runs) = provider("headless", "Hi.");
    let catalog = found(socket).await;
    let done = process(&cleanup_graph(), Some("en"), &catalog, "um hi", None).await;
    assert_eq!(done.text, "Hi.");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!((done.skipped, done.silent), (false, false));
    assert_eq!(done.trace.len(), 1);
    assert_eq!(done.trace[0].model, "t");
    assert_eq!(done.trace[0].skipped, None);
}

#[tokio::test]
async fn without_a_model_the_text_passes_as_heard_and_the_step_is_called_skipped() {
    let done = process(
        &cleanup_graph(),
        Some("en"),
        &Catalog::default(),
        "um hi",
        None,
    )
    .await;
    assert_eq!(done.text, "um hi");
    assert!(done.skipped);
    assert_eq!(done.trace.len(), 0);
}

#[tokio::test]
async fn a_provider_that_is_gone_passes_the_text_on_and_is_called_silent() {
    let (socket, _) = provider("gone", "Hi.");
    let catalog = found(socket.clone()).await;
    std::fs::remove_file(&socket).unwrap();
    let done = process(&cleanup_graph(), Some("en"), &catalog, "um hi", None).await;
    assert_eq!(done.text, "um hi");
    assert!(done.silent);
}

struct Cancelled(AtomicBool);

impl Progress for Cancelled {
    fn begin(&self, _: myna_core::activity::Kind, _: &str) {}
    fn report(&self, _: &myna_graphs::text_wire::StepProgress) {}
    fn end(&self, _: crate::Ending) {}
    fn was_skipped(&self, _: &str) -> bool {
        false
    }
    fn skipped(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::pending())
    }
    fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn a_cancelled_dictation_runs_no_step() {
    let (socket, runs) = provider("cancelled", "Hi.");
    let catalog = found(socket).await;
    let cancelled = Cancelled(AtomicBool::new(true));
    let done = process(
        &cleanup_graph(),
        Some("en"),
        &catalog,
        "um hi",
        Some(&cancelled),
    )
    .await;
    assert_eq!(done.text, "um hi");
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}
