#![cfg(test)]

use std::time::{Duration, Instant};

use myna_graphs::text::{self, Implementation, Tongue};

use super::*;
use crate::text::*;
use myna_graphs::graphs::GraphStep;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

/// A provider of one English cleanup model that answers every run with
/// `answer`.
fn provider(name: &str, answer: &'static str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-pipeline-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let reply = if line.contains("capabilities") {
                r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
            } else {
                serde_json::json!({ "text": answer }).to_string()
            };
            write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    path
}

/// A provider of one English cleanup model that answers "hi" to a run
/// carrying the setting `tau` as 0.8 and hands the text back otherwise.
fn provider_of_settings(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-options-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let reply = if line.contains("capabilities") {
                r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["en"]}}]}"#.to_owned()
            } else if line.contains(r#""options":{"tau":"0.8"}"#) {
                r#"{"text":"hi"}"#.to_owned()
            } else {
                r#"{"text":"um hi"}"#.to_owned()
            };
            write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    path
}

#[tokio::test]
async fn a_steps_settings_go_to_its_models_and_a_switched_off_step_keeps_its_own() {
    let socket = provider_of_settings("tau");
    let off = GraphStep {
        on: false,
        ..GraphStep::new("text.cleanup").with("tau", "0.1")
    };
    let steps = vec![off, GraphStep::new("text.cleanup").with("tau", "0.8")];
    let mut set = pipeline(Some(socket.clone()), steps).await;
    assert_eq!(set.process("um hi".into()).await, "hi");
    let mut unset = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
    assert_eq!(unset.process("um hi".into()).await, "um hi");
}

/// A provider of the same model, whose runs say each `(wait in ms,
/// line)` of `script` in turn, and declare `budget_ms`.
fn slow_provider(name: &str, budget_ms: u64, script: Vec<(u64, String)>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-slow-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let script = script.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                if line.contains("capabilities") {
                    let caps = format!(
                        r#"{{"protocol":"myna-text-v1","models":[{{"id":"t","task":"text.cleanup","class":"edit","budget_ms":{budget_ms},"covers":{{"language":["en"]}}}}],"tasks":[{{"task":"text.cleanup","label":"Ask AI","description":"d"}}]}}"#
                    );
                    drop(write.write_all(format!("{caps}\n").as_bytes()).await);
                    return;
                }
                if line.contains(r#""op":"warm""#) {
                    drop(write.write_all(b"{}\n").await);
                    return;
                }
                for (wait, reply) in script {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    if write
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    path
}

fn tracked() -> (
    std::sync::Arc<Tracker>,
    tokio::sync::mpsc::UnboundedReceiver<crate::activity::Out>,
) {
    let (tracker, rx) = Tracker::new(myna_core::activity::Timing::default());
    (std::sync::Arc::new(tracker), rx)
}

#[tokio::test]
async fn a_step_that_declares_a_longer_budget_gets_it_and_is_published_as_it_runs() {
    let say = |status: &str| format!(r#"{{"progress":{{"status":"{status}","percent":50}}}}"#);
    let socket = slow_provider(
        "budget",
        4000,
        vec![
            (10, say("Thinking")),
            (1300, r#"{"text":"So we go."}"#.to_owned()),
        ],
    );
    let (tracker, mut rx) = tracked();
    let mut slow = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
    slow.activity = Some(tracker);
    let started = Instant::now();
    assert_eq!(slow.process("um so we go".into()).await, "So we go.");
    assert!(
        started.elapsed() > STEP_BUDGET,
        "took longer than the default budget"
    );
    let mut seen = Vec::new();
    while let Ok(crate::activity::Out::Activity(json)) = rx.try_recv() {
        seen.push(myna_core::activity::Activity::parse(&json));
    }
    let thinking = seen
        .iter()
        .flatten()
        .find(|a| a.status == "Thinking")
        .unwrap();
    assert_eq!(
        (thinking.text.as_str(), thinking.percent),
        ("Ask AI", Some(50))
    );
    assert!(thinking.skippable);
    assert_eq!(seen.last(), Some(&None), "cleared once the step is over");
}

#[tokio::test]
async fn skipping_a_step_passes_the_text_on_at_once() {
    let socket = slow_provider("skip", 4000, vec![(3000, r#"{"text":"never"}"#.to_owned())]);
    let (tracker, _rx) = tracked();
    let mut slow = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
    slow.activity = Some(std::sync::Arc::clone(&tracker));
    let skipper = tokio::spawn(async move {
        while !tracker.skip() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let started = Instant::now();
    assert_eq!(slow.process("um so we go".into()).await, "um so we go");
    assert!(started.elapsed() < Duration::from_secs(2));
    skipper.await.unwrap();
    assert_eq!(
        slow.record.steps[0].skipped.as_deref(),
        Some("skipped by the user")
    );
}

#[tokio::test]
async fn a_cancel_skips_the_step_and_runs_no_more() {
    let socket = slow_provider(
        "cancel",
        4000,
        vec![(3000, r#"{"text":"never"}"#.to_owned())],
    );
    let (tracker, _rx) = tracked();
    let mut slow = pipeline(
        Some(socket),
        vec![
            GraphStep::new("text.cleanup"),
            GraphStep::new("text.cleanup"),
        ],
    )
    .await;
    slow.activity = Some(std::sync::Arc::clone(&tracker));
    tracker.base(Some(Kind::Transcribing));
    let canceller = tokio::spawn({
        let tracker = std::sync::Arc::clone(&tracker);
        async move {
            while !tracker.skip() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tracker.cancel().set();
        }
    });
    let started = Instant::now();
    assert_eq!(slow.process("um so we go".into()).await, "um so we go");
    canceller.await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(slow.record.steps.len(), 1, "the second step never ran");
    assert!(slow.cancel().unwrap().is_set());
}

#[tokio::test]
async fn escape_twice_before_the_end_delivers_nothing_and_records_a_cancel() {
    use myna_graphs::graphs::{Output, Sink};
    let (tracker, _rx) = tracked();
    let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
    let board_dyn = std::sync::Arc::clone(&board);
    let mut p = pipeline(None, Vec::new()).await.clipboard(board_dyn);
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![Output {
        sink: Sink::Clipboard,
        steps: Vec::new(),
    }];
    let path = std::env::temp_dir().join(format!("myna-esc-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.activity = Some(std::sync::Arc::clone(&tracker));
    p.prepare();
    p.passed("Hello there.");
    tracker.cancel().set();
    p.finished(Ending::Typed, "").await;
    assert!(
        board.0.lock().unwrap().is_empty(),
        "a cancel copies nothing"
    );
    let kept = std::fs::read_to_string(&path).unwrap();
    assert!(kept.contains(r#""outcome":"cancelled""#), "{kept}");
    p.prepare();
    p.passed("Next.");
    p.finished(Ending::Typed, "").await;
    assert_eq!(
        *board.0.lock().unwrap(),
        ["Next."],
        "the next dictation is not cancelled"
    );
}

#[tokio::test]
async fn a_step_that_says_nothing_still_reads_as_before() {
    let (tracker, mut rx) = tracked();
    let mut quiet = pipeline(
        Some(provider("quiet", "So we go.")),
        vec![GraphStep::new("text.cleanup")],
    )
    .await;
    quiet.activity = Some(tracker);
    assert_eq!(quiet.process("um so we go".into()).await, "So we go.");
    assert!(rx.try_recv().is_ok(), "the step was published");
}

#[tokio::test]
async fn a_rescan_request_publishes_a_provider_that_came_since() {
    let socket = provider("rescan", "unused");
    let found: std::sync::Arc<std::sync::Mutex<Vec<Source>>> = std::sync::Arc::default();
    let (_, graph) = tokio::sync::watch::channel(None);
    let pipeline = Pipeline::new(graph, Live::new(None), Live::new(None), {
        let found = std::sync::Arc::clone(&found);
        move || found.lock().unwrap().clone()
    });
    assert!(format!("{pipeline:?}").contains("Pipeline"));
    let requests = std::sync::Arc::new(tokio::sync::Notify::new());
    pipeline.rescan_on(std::sync::Arc::clone(&requests));
    let mut catalog = pipeline.catalog();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        catalog.borrow_and_update().served,
        <[myna_graphs::text_wire::Served; 0]>::default()
    );

    found.lock().unwrap().push(Source {
        provider: "myna-text".into(),
        socket,
        voice: false,
    });
    requests.notify_one();
    tokio::time::timeout(Duration::from_secs(5), catalog.changed())
        .await
        .expect("a rescan within 5 s")
        .unwrap();
    assert_eq!(catalog.borrow().served[0].provider, "myna-text");
}

/// A provider whose cleanup model needs a component until `installed`
/// exists beside its socket, and answers every run with "So we go.".
fn provider_awaiting_a_component(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("myna-awaiting-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let (path, installed) = (dir.join("s.sock"), dir.join("installed"));
    let listener = UnixListener::bind(&path).unwrap();
    let there = installed.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let reply = if line.contains("capabilities") {
                let install = if there.exists() {
                    ""
                } else {
                    r#","install":"model-x""#
                };
                format!(
                    r#"{{"protocol":"myna-text-v1","models":[{{"id":"t","task":"text.cleanup","class":"edit","covers":{{"language":["en"]}}{install}}}]}}"#
                )
            } else {
                r#"{"text":"So we go."}"#.to_owned()
            };
            write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    (path, installed)
}

#[tokio::test]
async fn a_component_installed_under_a_running_session_is_used_without_a_new_one() {
    let (socket, installed) = provider_awaiting_a_component("component");
    let mut running = pipeline(Some(socket), vec![GraphStep::new("text.cleanup")]).await;
    assert_eq!(running.process("um so we go".into()).await, "um so we go");
    std::fs::write(installed, "").unwrap();
    let used = async {
        while running.process("um so we go".into()).await != "So we go." {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), used)
        .await
        .expect("the installed component is found");
}

async fn pipeline(socket: Option<PathBuf>, steps: Vec<GraphStep>) -> Pipeline {
    let graph = Graph::new("c", "C", steps);
    let (_, graph) = tokio::sync::watch::channel(Some(graph));
    let mut pipeline = Pipeline::new(
        graph,
        Live::new(Some("en".into())),
        Live::new(None),
        move || {
            let socket = socket.iter().cloned();
            let snap = || "myna-text".to_owned();
            socket
                .map(|socket| Source {
                    provider: snap(),
                    socket,
                    voice: false,
                })
                .collect()
        },
    );
    pipeline.prepare();
    let found = pipeline.catalog();
    for _ in 0..200 {
        if !found.borrow().models.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    pipeline
}

#[tokio::test]
async fn a_checked_answer_is_typed_and_a_bad_one_is_not() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut good = pipeline(Some(provider("good", "So we go.")), tidy.clone()).await;
    assert!(good.holds());
    assert_eq!(good.process("um so we go".into()).await, "So we go.");
    let mut bad = pipeline(Some(provider("bad", "So we leave.")), tidy).await;
    assert_eq!(bad.process("um so we go".into()).await, "um so we go");
}

/// A provider of one cleanup model that takes any language and answers
/// "Hola." only to a run told the text is in Spanish or in no language.
fn provider_of_any_language(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-any-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let reply = if line.contains("capabilities") {
                r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.cleanup","class":"edit","covers":{"language":["any"]}}]}"#.to_owned()
            } else if line.contains(r#""language":"es""#) || line.contains(r#""language":"""#) {
                r#"{"text":"Hola."}"#.to_owned()
            } else {
                r#"{"text":"Wrong."}"#.to_owned()
            };
            write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    path
}

#[tokio::test]
async fn a_step_that_takes_any_language_runs_on_spanish_told_it_is_spanish() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut any = pipeline(Some(provider_of_any_language("es")), tidy).await;
    any.heard_language("es");
    assert_eq!(any.process("um hola".into()).await, "Hola.");
}

#[tokio::test]
async fn the_language_the_model_heard_routes_the_steps_over_the_setting() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut set = pipeline(Some(provider("setting", "So we go.")), tidy.clone()).await;
    assert_eq!(set.process("um so we go".into()).await, "So we go.");
    assert_eq!(set.record.language, "en");
    let mut heard = pipeline(Some(provider("heard", "So we go.")), tidy).await;
    heard.heard_language("es");
    assert_eq!(
        heard.process("um so we go".into()).await,
        "um so we go",
        "an English-only cleanup does not run on Spanish"
    );
    assert_eq!(heard.record.language, "es");
    heard.prepare();
    assert_eq!(heard.heard, None, "the next dictation starts afresh");
}

#[tokio::test]
async fn one_window_of_another_language_does_not_turn_the_steps_off() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut p = pipeline(Some(provider("odd-window", "So we go.")), tidy).await;
    p.heard_language("en");
    p.heard_language("nl");
    assert_eq!(p.heard.as_deref(), Some("en"));
    assert_eq!(p.process("um so we go".into()).await, "So we go.");
    p.heard_language("en");
    p.heard_language("nl");
    p.heard_language("nl");
    assert_eq!(
        p.heard.as_deref(),
        Some("nl"),
        "told twice, it is another language"
    );
}

#[tokio::test]
async fn a_word_that_names_no_language_keeps_the_one_last_detected() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut english = pipeline(Some(provider("lone-en", "Period.")), tidy.clone()).await;
    english.started.1 = None;
    english.heard_language("en");
    english.process("um so we go".into()).await;
    english.prepare();
    assert_eq!(
        english.process("period.".into()).await,
        "Period.",
        "said alone after an English sentence, it is English"
    );

    let mut spanish = pipeline(Some(provider("lone-es", "Period.")), tidy.clone()).await;
    spanish.started.1 = None;
    spanish.system = Some("en".into());
    spanish.heard_language("es");
    spanish.prepare();
    assert_eq!(
        spanish.process("period.".into()).await,
        "period.",
        "after Spanish it stays off the English step"
    );
    spanish.recent = spanish.recent.take().map(|(l, at)| {
        (
            l,
            at.checked_sub(RECENT_FOR + Duration::from_secs(1))
                .unwrap_or(at),
        )
    });
    assert_eq!(
        spanish.process("period.".into()).await,
        "Period.",
        "a detection from long ago says nothing: the system language, English here, does"
    );
}

#[tokio::test]
async fn the_first_word_with_nothing_detected_is_in_the_system_language() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut english = pipeline(Some(provider("first-en", "OK.")), tidy.clone()).await;
    english.started.1 = None;
    english.system = Some("en".into());
    assert_eq!(english.process("ok".into()).await, "OK.");
    let mut spanish = pipeline(Some(provider("first-es", "OK.")), tidy).await;
    spanish.started.1 = None;
    spanish.system = Some("es".into());
    assert_eq!(spanish.process("ok".into()).await, "ok");
}

#[tokio::test]
async fn a_step_told_the_language_that_takes_any_when_none_was_detected_gets_the_system_one() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let mut any = pipeline(Some(provider_of_any_language("unset")), tidy).await;
    any.heard_language("es");
    assert_eq!(any.process("um hola".into()).await, "Hola.");
}

/// A translator from Japanese that counts the warm-up calls it gets.
fn warm_counting(name: &str, warms: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-warm-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let reply = if line.contains("capabilities") {
                r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.translate","class":"translate","covers":{"language":["ja"],"to":["en"]}}]}"#.to_owned()
            } else {
                if line.contains("warm") {
                    warms.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                r#"{"text":"hi"}"#.to_owned()
            };
            write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    path
}

/// A translator from Japanese that answers only once it was warmed,
/// which takes a moment: a step given the text sooner gives up on it.
fn slow_to_warm(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-slow-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let warmed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let warmed = std::sync::Arc::clone(&warmed);
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    r#"{"protocol":"myna-text-v1","models":[{"id":"t","task":"text.translate","class":"translate","covers":{"language":["ja"],"to":["en"]}}]}"#.to_owned()
                } else if line.contains("warm") {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    warmed.store(true, std::sync::atomic::Ordering::SeqCst);
                    r#"{"text":""}"#.to_owned()
                } else {
                    if !warmed.load(std::sync::atomic::Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    r#"{"text":"hello there"}"#.to_owned()
                };
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            });
        }
    });
    path
}

/// A translator from Japanese whose model is cold: it answers a run only
/// once warmed, which takes a moment, and a run before that takes
/// longer than any step waits. `installed` names a file whose absence
/// leaves a component to install; `warms` counts the warm-ups.
fn cold_translator(
    name: &str,
    installed: Option<PathBuf>,
    warms: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> PathBuf {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = std::env::temp_dir().join(format!("myna-cold-{}-{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let warmed = std::sync::Arc::new(AtomicBool::new(false));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (warmed, warms, installed) = (
                std::sync::Arc::clone(&warmed),
                std::sync::Arc::clone(&warms),
                installed.clone(),
            );
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let reply = if line.contains("capabilities") {
                    let install = if installed.is_none_or(|file| file.exists()) {
                        ""
                    } else {
                        r#","install":"model-x""#
                    };
                    format!(
                        r#"{{"protocol":"myna-text-v1","models":[{{"id":"t","task":"text.translate","class":"translate","covers":{{"language":["ja"],"to":["en"]}}{install}}}]}}"#
                    )
                } else if line.contains("warm") {
                    warms.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    warmed.store(true, Ordering::SeqCst);
                    r#"{"text":""}"#.to_owned()
                } else {
                    if !warmed.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    r#"{"text":"hello there"}"#.to_owned()
                };
                drop(write.write_all(format!("{reply}\n").as_bytes()).await);
            });
        }
    });
    path
}

/// A session in Japanese, begun as a dictation or a captions session
/// begins, once the providers have answered.
async fn in_japanese(socket: PathBuf) -> Pipeline {
    let translate = vec![GraphStep::new("text.translate").with("to", "en")];
    let graph = Graph::new("c", "C", translate);
    let (_, graph) = tokio::sync::watch::channel(Some(graph));
    let p = Pipeline::new(
        graph,
        Live::new(Some("ja".into())),
        Live::new(None),
        move || {
            vec![Source {
                provider: "myna-text".to_owned(),
                socket: socket.clone(),
                voice: false,
            }]
        },
    );
    let found = p.catalog();
    for _ in 0..200 {
        if !found.borrow().models.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    p
}

const HELLO: &str = "\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}";

/// The first dictation of the Interpreter logged "text.translate
/// skipped: provider timed out": the session's warm-up was running
/// while the text went in, and the step gave up on the loading model.
#[tokio::test]
async fn the_first_text_waits_for_the_warm_up_the_session_began_with() {
    let warms = std::sync::Arc::default();
    let mut p = in_japanese(cold_translator("first", None, warms)).await;
    assert_eq!(p.process(HELLO.into()).await, "hello there");
    assert_eq!(p.problem(), None);
}

/// A dictation whose step is not installed types the words as heard; the
/// person is told why, not left to think the setup ran.
#[tokio::test]
async fn a_dictation_whose_step_is_not_installed_ends_with_a_notice() {
    let file = std::env::temp_dir().join(format!("myna-never-installed-{}", std::process::id()));
    drop(std::fs::remove_file(&file));
    let warms = std::sync::Arc::default();
    let mut p = in_japanese(cold_translator("notice", Some(file), warms)).await;
    assert_eq!(p.process(HELLO.into()).await, HELLO);
    p.finished(Ending::Typed, "").await;
    let notice = p.notice().expect("a notice");
    assert!(notice.contains("show as they were heard"), "{notice}");
}

/// A pair installed under a running captions session was never loaded:
/// the session had begun without it, and every sentence met it cold.
#[tokio::test]
async fn a_component_installed_under_a_session_is_warmed_before_the_next_text() {
    let file = std::env::temp_dir().join(format!("myna-cold-installed-{}", std::process::id()));
    drop(std::fs::remove_file(&file));
    let warms = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
    let mut p = in_japanese(cold_translator(
        "installed",
        Some(file.clone()),
        std::sync::Arc::clone(&warms),
    ))
    .await;
    assert_eq!(p.process(HELLO.into()).await, HELLO, "not installed yet");
    assert_ne!(p.missing, <[(String, String); 0]>::default());
    std::fs::write(&file, "").unwrap();
    let used = async {
        while p.process(HELLO.into()).await != "hello there" {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(12), used)
        .await
        .expect("the installed pair is warmed and answers");
    assert_eq!(p.problem(), None);
    assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A step that did not answer has its models warmed, once, however
/// they came to be cold.
#[tokio::test]
async fn a_step_that_did_not_answer_has_its_models_warmed_again() {
    let warms = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
    let mut p = in_japanese(cold_translator(
        "silent",
        None,
        std::sync::Arc::clone(&warms),
    ))
    .await;
    // Let the session's own warm-up end and forget it, as a provider
    // that restarted would have forgotten the model.
    p.loaded().await;
    assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 1);
    p.silent = true;
    assert_eq!(p.process(HELLO.into()).await, "hello there");
    assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 2);
    p.silent = true;
    p.process(HELLO.into()).await;
    assert_eq!(
        warms.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "not again within a few seconds"
    );
}

#[tokio::test]
async fn the_first_sentence_waits_for_the_route_it_was_heard_in_to_load() {
    let translate = vec![GraphStep::new("text.translate").with("to", "en")];
    let mut p = pipeline(Some(slow_to_warm("ja")), translate).await;
    p.heard_language("ja");
    assert_eq!(
        p.process("\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}".into())
            .await,
        "hello there"
    );
}

/// While the route heard loads, a draft shows as heard and says nothing
/// of it: the notice flashed on every video until the model was warm.
#[tokio::test]
async fn a_draft_during_the_load_shows_as_heard_without_a_notice() {
    let translate = vec![GraphStep::new("text.translate").with("to", "en")];
    let mut p = pipeline(Some(slow_to_warm("draft")), translate).await;
    p.heard_language("ja");
    let began = Instant::now();
    let draft = "\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}";
    assert_eq!(p.process_draft(draft.into()).await, draft);
    assert!(began.elapsed() < Duration::from_secs(1), "did not wait");
    assert_eq!(p.problem(), None);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(p.process_draft(draft.into()).await, "hello there");
    assert_eq!(p.problem(), None);
}

/// The first sentence of a Japanese video timed out, for the route
/// from Japanese was only warmed once the language was heard.
#[tokio::test]
async fn the_route_for_the_language_heard_is_warmed_when_it_is_heard() {
    let warms = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let translate = vec![GraphStep::new("text.translate").with("to", "en")];
    let mut p = pipeline(
        Some(warm_counting("ja", std::sync::Arc::clone(&warms))),
        translate,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        warms.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "English: nothing to do"
    );
    p.heard_language("ja");
    for _ in 0..100 {
        if warms.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(warms.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn without_a_model_or_with_the_step_off_text_passes_as_heard() {
    let mut none = pipeline(None, vec![GraphStep::new("text.cleanup")]).await;
    assert_eq!(none.process("um hi".into()).await, "um hi");
    let off = vec![GraphStep {
        on: false,
        ..GraphStep::new("text.cleanup")
    }];
    let mut off = pipeline(Some(provider("off", "hi")), off).await;
    assert!(!off.holds());
    assert_eq!(off.process("um hi".into()).await, "um hi");
}

#[tokio::test]
async fn a_press_runs_the_graph_it_is_given() {
    let mut p = pipeline(None, Vec::new()).await;
    assert!(!p.holds());
    let named = std::sync::Arc::new(std::sync::Mutex::new(None::<Graph>));
    let mut p = std::mem::replace(&mut p, pipeline(None, Vec::new()).await).per_press({
        let named = std::sync::Arc::clone(&named);
        move || named.lock().unwrap().clone()
    });
    p.prepare();
    assert!(!p.holds(), "a press naming none runs none");
    *named.lock().unwrap() = Some(Graph::new(
        "own",
        "Own",
        vec![GraphStep::new("text.cleanup")],
    ));
    p.prepare();
    assert!(p.holds());
}

#[tokio::test]
async fn a_dictation_without_a_graph_is_recorded_as_heard() {
    let mut p = pipeline(None, Vec::new()).await;
    let path = std::env::temp_dir().join(format!("myna-plain-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.graph = tokio::sync::watch::channel(None).1;
    p.prepare();
    p.passed("One.");
    p.passed(" Two.");
    p.finished(Ending::Typed, "").await;
    let entries = history::read(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].heard.as_str(), entries[0].typed.as_str()),
        ("One. Two.", "One. Two.")
    );
    assert_eq!(entries[0].graph, Default::default());
    std::fs::remove_file(&path).unwrap();
}

/// The press's recording goes into the record with its dictation, and
/// only there: a dictation that is not recorded leaves no file, and the
/// next press never inherits it.
#[tokio::test]
async fn a_recorded_dictation_keeps_its_recording() {
    let dir = std::env::temp_dir().join(format!("myna-taped-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    let path = dir.join("history.jsonl");
    let pcm = [1u8, 0, 2, 0];
    let tape = crate::tape::Tape::filled(myna_core::AudioFormat::default(), &pcm);
    let served = Live::new(Some(("myna-parakeet".to_owned(), "cpu".to_owned())));
    let mut p = pipeline(None, Vec::new())
        .await
        .tape(tape.clone())
        .served(served);
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.graph = tokio::sync::watch::channel(None).1;
    p.prepare();
    p.passed("Hello.");
    p.finished(Ending::Typed, "").await;
    let entries = history::read(&path);
    assert_eq!(
        (entries[0].model.as_str(), entries[0].engine.as_str()),
        ("myna-parakeet", "cpu")
    );
    let saved = history::audio_path(&path, &entries[0]).unwrap();
    assert!(std::fs::read(saved).unwrap().ends_with(&pcm));
    assert_eq!(tape.take(), None, "taken");

    // Heard nothing: no line, so no recording either.
    let tape = crate::tape::Tape::filled(myna_core::AudioFormat::default(), &pcm);
    let mut p = p.tape(tape.clone());
    p.prepare();
    p.finished(Ending::Typed, "").await;
    assert_eq!(history::read(&path).len(), 1);
    assert_eq!(
        std::fs::read_dir(history::audio_dir(&path))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(tape.take(), None, "not left for the next press");
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn a_rejected_answer_is_recorded_beside_why() {
    let mut p = pipeline(
        Some(provider("rejected", "we should leave")),
        vec![GraphStep::new("text.cleanup")],
    )
    .await;
    let path = std::env::temp_dir().join(format!("myna-rejected-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    p.process("we should go".into()).await;
    p.finished(Ending::Typed, "").await;
    let entries = history::read(&path);
    let step = &entries[0].steps[0];
    assert_eq!(step.skipped.as_deref(), Some("NewWord"));
    assert_eq!(step.rejected, "we should leave");
    assert_eq!(step.output, "we should go", "what the step passed on");
    assert_eq!(entries[0].typed, "we should go");
    std::fs::remove_file(&path).unwrap();
}

#[tokio::test]
async fn a_dictation_typed_in_pieces_is_recorded_once() {
    let mut p = pipeline(
        Some(provider("record", "So.")),
        vec![GraphStep::new("text.cleanup")],
    )
    .await;
    let path = std::env::temp_dir().join(format!("myna-record-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    p.process("um so".into()).await;
    p.process("uh so".into()).await;
    p.finished(Ending::FocusLost, "and then").await;
    let text = std::fs::read_to_string(&path).unwrap();
    let entries: Vec<Entry> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(entries.len(), 1, "{text}");
    assert_eq!(entries[0].heard, "um so uh so and then");
    assert_eq!(entries[0].typed, "So. So.");
    let [step] = entries[0].steps.as_slice() else {
        panic!("one step for both pieces: {text}");
    };
    assert_eq!(
        (step.input.as_str(), step.output.as_str()),
        ("um so uh so", "So. So.")
    );
    assert_eq!((step.pieces, step.used), (2, 2));
    assert_eq!(entries[0].outcome, Ending::FocusLost);
    p.history.set(None);
    p.prepare();
    p.process("um so".into()).await;
    p.finished(Ending::Typed, "").await;
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        text,
        "off records nothing"
    );
}

/// A scratch folder and an empty file in it, granted as Settings does.
fn granted(tag: &str, name: &str) -> (PathBuf, PathBuf, myna_graphs::graphs::Sink) {
    let dir = std::env::temp_dir().join(format!("myna-file-{tag}-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, "").unwrap();
    let sink = myna_graphs::graphs::picked_file(&path, &path);
    (dir, path, sink)
}

#[tokio::test]
async fn a_file_output_saves_the_dictation_and_types_nothing() {
    use myna_graphs::graphs::Output;
    let (dir, path, sink) = granted("saves", "d.txt");
    let mut p = pipeline(None, Vec::new()).await;
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![Output {
        sink,
        steps: Vec::new(),
    }];
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = None;
    p.prepare();
    assert!(!p.types());
    p.passed("One.");
    p.passed(" Two.");
    p.finished(Ending::Typed, "").await;
    assert_eq!(p.notice(), None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "One. Two.\n");
    std::fs::remove_file(&path).unwrap();
    p.prepare();
    p.passed("Lost?");
    p.finished(Ending::Typed, "").await;
    assert!(p.notice().is_some());
    assert_eq!(p.notice(), None, "told once");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_file_job_types_nothing_saves_its_text_and_reports_back() {
    use crate::files::{FileJob, FileJobs};
    use myna_graphs::graphs::{Output, Sink};
    let (dir, talk, _) = granted("job", "talk.txt");
    let none = dir.join("none.txt");
    std::fs::write(&none, "").unwrap();
    let files = std::sync::Arc::new(FileJobs::default());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    files.announce_on(tx);
    // A dictation setup that types and speaks.
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![
        Output {
            sink: Sink::Type,
            steps: Vec::new(),
        },
        Output {
            sink: Sink::Speak,
            steps: Vec::new(),
        },
    ];
    let mut p = pipeline(None, Vec::new())
        .await
        .files(std::sync::Arc::clone(&files));
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = None;
    p.prepare();
    assert!(p.types(), "a press is a dictation");

    let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
    assert!(files.submit(FileJob {
        setup: "s".into(),
        name: talk.to_string_lossy().into_owned(),
        pcm: read.into(),
    }));
    p.prepare();
    assert!(!p.types(), "a file types nowhere");
    p.passed("One.");
    p.finished(Ending::Typed, "").await;
    assert_eq!(std::fs::read_to_string(&talk).unwrap(), "One.\n");
    let result = rx.try_recv().unwrap();
    assert_eq!(
        (result.name.as_str(), result.ok),
        (talk.to_str().unwrap(), true)
    );

    // The next press is a dictation again; a silent file says so.
    p.prepare();
    let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
    files.submit(FileJob {
        setup: "s".into(),
        name: none.to_string_lossy().into_owned(),
        pcm: read.into(),
    });
    p.prepare();
    p.finished(Ending::Typed, "").await;
    let result = rx.try_recv().unwrap();
    assert!(!result.ok);
    assert_eq!(std::fs::read_to_string(&none).unwrap(), "");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file job through `outputs`, with the clipboard `board`; the
/// folder and the text file Settings granted, and the result announced.
async fn file_job(
    outputs: Vec<myna_graphs::graphs::Sink>,
    board: Option<std::sync::Arc<Board>>,
    tag: &str,
) -> (PathBuf, PathBuf, crate::files::FileResult) {
    let (dir, talk, _) = granted(tag, "talk.txt");
    let result = file_job_in(&talk, outputs, board).await;
    (dir, talk, result)
}

async fn file_job_in(
    text: &std::path::Path,
    outputs: Vec<myna_graphs::graphs::Sink>,
    board: Option<std::sync::Arc<Board>>,
) -> crate::files::FileResult {
    use crate::files::{FileJob, FileJobs};
    use myna_graphs::graphs::Output;
    let files = std::sync::Arc::new(FileJobs::default());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    files.announce_on(tx);
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = outputs
        .into_iter()
        .map(|sink| Output {
            sink,
            steps: Vec::new(),
        })
        .collect();
    let mut p = pipeline(None, Vec::new())
        .await
        .files(std::sync::Arc::clone(&files));
    if let Some(board) = board {
        p = p.clipboard(board);
    }
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = None;
    let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
    assert!(files.submit(FileJob {
        setup: "s".into(),
        name: text.to_string_lossy().into_owned(),
        pcm: read.into(),
    }));
    p.prepare();
    p.passed("One.");
    p.finished(Ending::Typed, "").await;
    rx.try_recv().unwrap()
}

/// A file transcription is not a dictation: with the record on it leaves
/// no entry, and the next dictation on the same pipeline still does.
#[tokio::test]
async fn a_file_job_leaves_the_history_untouched_and_a_dictation_still_writes_one() {
    use crate::files::{FileJob, FileJobs};
    let (dir, talk, sink) = granted("no-history", "talk.txt");
    let path = dir.join("history.jsonl");
    let files = std::sync::Arc::new(FileJobs::default());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    files.announce_on(tx);
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![myna_graphs::graphs::Output {
        sink,
        steps: Vec::new(),
    }];
    let mut p = pipeline(None, Vec::new())
        .await
        .files(std::sync::Arc::clone(&files));
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
    assert!(files.submit(FileJob {
        setup: "s".into(),
        name: talk.to_string_lossy().into_owned(),
        pcm: read.into(),
    }));
    p.prepare();
    p.passed("One.");
    p.finished(Ending::Typed, "").await;
    assert!(rx.try_recv().unwrap().ok);
    assert_eq!(history::read(&path).len(), 0);

    p.prepare();
    p.passed("Two.");
    p.finished(Ending::Typed, "").await;
    let entries = history::read(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].heard, "Two.");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file job that heard nothing, ended on the grace after Stop or on its own.
async fn silent_file_job(gave_up: bool, tag: &str) -> crate::files::FileResult {
    use crate::files::{FileJob, FileJobs};
    let (dir, talk, _) = granted(tag, "talk.txt");
    let files = std::sync::Arc::new(FileJobs::default());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    files.announce_on(tx);
    let mut p = pipeline(None, Vec::new())
        .await
        .files(std::sync::Arc::clone(&files));
    p.record_to = None;
    let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
    assert!(files.submit(FileJob {
        setup: "s".into(),
        name: talk.to_string_lossy().into_owned(),
        pcm: read.into(),
    }));
    p.prepare();
    if gave_up {
        files.set_gave_up();
    }
    p.finished(Ending::Typed, "").await;
    std::fs::remove_dir_all(&dir).unwrap();
    rx.try_recv().unwrap()
}

#[tokio::test]
async fn a_stopped_file_that_gave_up_before_the_model_answered_does_not_say_no_speech() {
    let result = silent_file_job(true, "gave-up").await;
    assert!(!result.ok, "{result:?}");
    assert_eq!(
        result.message,
        "Stopped before the speech model answered; nothing was saved"
    );
}

#[tokio::test]
async fn a_file_with_no_speech_says_so() {
    let result = silent_file_job(false, "no-speech").await;
    assert!(
        !result.ok && result.message == "No speech found",
        "{result:?}"
    );
}

#[tokio::test]
async fn a_file_with_only_the_clipboard_is_copied_and_saves_no_text() {
    use myna_graphs::graphs::Sink;
    let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
    let (dir, talk, result) = file_job(
        vec![Sink::Clipboard],
        Some(std::sync::Arc::clone(&board)),
        "clip",
    )
    .await;
    assert_eq!(*board.0.lock().unwrap(), ["One."]);
    assert_eq!(std::fs::read_to_string(&talk).unwrap(), "");
    assert!(result.ok, "{result:?}");
    assert!(result.copied && result.saved.is_empty() && result.message.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_clipboard_that_fails_saves_the_text_instead_and_says_both() {
    use myna_graphs::graphs::Sink;
    let (dir, talk, result) = file_job(vec![Sink::Clipboard], None, "lost").await;
    assert_eq!(std::fs::read_to_string(&talk).unwrap(), "One.\n");
    assert!(result.ok && !result.copied, "{result:?}");
    assert_eq!(result.saved, [talk.to_str().unwrap()]);
    assert!(result.message.starts_with("Not copied"), "{result:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn the_clipboard_and_a_file_both_get_the_text_and_no_other_file() {
    use myna_graphs::graphs::Sink;
    let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
    let (dir, notes, sink) = granted("both", "notes.md");
    let talk = dir.join("talk.txt");
    std::fs::write(&talk, "").unwrap();
    let result = file_job_in(
        &talk,
        vec![Sink::Clipboard, sink],
        Some(std::sync::Arc::clone(&board)),
    )
    .await;
    assert_eq!(*board.0.lock().unwrap(), ["One."]);
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "One.\n");
    assert_eq!(std::fs::read_to_string(&talk).unwrap(), "");
    assert!(result.ok && result.copied && result.message.is_empty());
    assert_eq!(result.saved, [notes.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_file_that_cannot_be_saved_anywhere_is_not_ok() {
    use myna_graphs::graphs::Sink;
    let (dir, talk, _) = granted("nowhere", "talk.txt");
    std::fs::remove_file(&talk).unwrap();
    // The granted text file is gone, so the job reports it.
    let result = file_job_in(&talk, vec![Sink::Clipboard], None).await;
    assert!(!result.ok && result.saved.is_empty() && !result.copied);
    assert!(result.message.starts_with("Not copied"), "{result:?}");
    assert!(result.message.contains(". Not saved"), "{result:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_voice_follows_a_translation() {
    use myna_graphs::graphs::GraphStep;
    let pair = Implementation {
        task: "text.translate".into(),
        class: text::Class::Translate,
        accepts: Tongue::parse("en"),
        produces: Tongue::parse("fr"),
        installed: true,
        latency_ms: 1,
        quality: 500,
    };
    let mut graph = Graph::new(
        "t",
        "T",
        vec![GraphStep::new("text.translate").with("to", "fr")],
    );
    let impls = [pair];
    assert_eq!(spoken_language(&graph, Some("en"), &impls), "fr");
    assert_eq!(spoken_language(&graph, Some("en"), &[]), "en");
    graph.language = "en-GB".into();
    assert_eq!(spoken_language(&graph, Some("de"), &impls), "fr");
    graph.steps.clear();
    assert_eq!(spoken_language(&graph, Some("de"), &impls), "en");
}

#[tokio::test]
async fn a_read_aloud_output_without_steps_reads_what_was_typed() {
    use myna_graphs::graphs::{Output, Sink};
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![
        Output::default(),
        Output {
            sink: Sink::Speak,
            steps: vec![],
        },
    ];
    let said = for_speaking(&graph, Some("de"), &Catalog::default(), "Hallo.").await;
    assert_eq!(said, ("Hallo.".to_owned(), "de".to_owned()));
    graph.outputs[1].steps = vec![GraphStep::new("text.translate").with("to", "fr")];
    let said = for_speaking(&graph, Some("de"), &Catalog::default(), "Hallo.").await;
    assert_eq!(
        said,
        ("Hallo.".to_owned(), "de".to_owned()),
        "a step that cannot run leaves it"
    );
}

struct Voice(
    std::sync::Mutex<Vec<String>>,
    bool,
    std::sync::atomic::AtomicUsize,
);

#[async_trait]
impl Speaker for Voice {
    fn hush(&self) {
        self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    async fn speak(
        &self,
        text: &str,
        _language: Option<&str>,
        _voice: Option<&str>,
    ) -> Result<(), myna_platform::speech::SpeakError> {
        if self.1 {
            return Err(myna_platform::speech::SpeakError::Unavailable("x".into()));
        }
        self.0.lock().unwrap().push(text.into());
        Ok(())
    }
}

#[tokio::test]
async fn a_new_dictation_hushes_the_reading() {
    let voice = std::sync::Arc::new(Voice(
        std::sync::Mutex::default(),
        false,
        std::sync::atomic::AtomicUsize::default(),
    ));
    let voice_dyn = std::sync::Arc::clone(&voice);
    let mut p = pipeline(None, Vec::new()).await.speaker(voice_dyn);
    let hushes = || voice.2.load(std::sync::atomic::Ordering::SeqCst);
    let before = hushes();
    p.prepare();
    assert_eq!(hushes(), before + 1);
}

#[tokio::test]
async fn a_read_aloud_output_speaks_after_the_end_and_is_recorded() {
    use myna_graphs::graphs::{Output, Sink};
    let voice = std::sync::Arc::new(Voice(
        std::sync::Mutex::default(),
        false,
        std::sync::atomic::AtomicUsize::default(),
    ));
    let voice_dyn = std::sync::Arc::clone(&voice);
    let mut p = pipeline(None, Vec::new()).await.speaker(voice_dyn);
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![Output {
        sink: Sink::Speak,
        steps: Vec::new(),
    }];
    let path = std::env::temp_dir().join(format!("myna-speak-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    assert!(!p.types(), "only speaking types nothing");
    p.passed("One.");
    assert!(voice.0.lock().unwrap().is_empty(), "not before the end");
    p.finished(Ending::Typed, "").await;
    assert_eq!(*voice.0.lock().unwrap(), ["One."]);
    assert_eq!(p.notice(), None);
    p.prepare();
    p.passed("Cancelled.");
    p.finished(Ending::Cancelled, "").await;
    assert_eq!(voice.0.lock().unwrap().len(), 1, "a cancel speaks nothing");

    let mute = std::sync::Arc::new(Voice(
        std::sync::Mutex::default(),
        true,
        std::sync::atomic::AtomicUsize::default(),
    ));
    p = p.speaker(mute);
    p.prepare();
    p.passed("Two.");
    p.finished(Ending::Typed, "").await;
    assert!(p.notice().unwrap().starts_with("Not spoken"));
    let mut entries = history::read(&path);
    entries.reverse();
    assert_eq!(entries.len(), 3, "a failed speak keeps the dictation");
    assert!(entries[0].delivered[0].ok);
    assert!(entries[1].delivered.is_empty(), "a cancel delivers nothing");
    assert_eq!(entries[2].typed, "Two.");
    assert_eq!(entries[2].delivered[0].output, "speak");
    assert!(!entries[2].delivered[0].ok);
    std::fs::remove_file(&path).unwrap();
}

struct Board(std::sync::Mutex<Vec<String>>);

#[async_trait]
impl Clipboard for Board {
    async fn set_text(&self, text: &str) -> Result<(), myna_platform::clipboard::ClipboardError> {
        self.0.lock().unwrap().push(text.into());
        Ok(())
    }
}

#[tokio::test]
async fn a_clipboard_output_copies_after_the_end_and_types_nothing() {
    use myna_graphs::graphs::{Output, Sink};
    let board = std::sync::Arc::new(Board(std::sync::Mutex::default()));
    let board_dyn = std::sync::Arc::clone(&board);
    let mut p = pipeline(None, Vec::new()).await.clipboard(board_dyn);
    let mut graph = Graph::new("s", "S", Vec::new());
    graph.outputs = vec![Output {
        sink: Sink::Clipboard,
        steps: Vec::new(),
    }];
    let path = std::env::temp_dir().join(format!("myna-clip-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));
    p.graph = tokio::sync::watch::channel(Some(graph)).1;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    assert!(!p.types(), "only copying types nothing");
    p.passed("One.");
    assert!(board.0.lock().unwrap().is_empty(), "not before the end");
    p.finished(Ending::Typed, "").await;
    assert_eq!(*board.0.lock().unwrap(), ["One."]);
    assert_eq!(p.notice(), None);
    p.prepare();
    p.passed("Cancelled.");
    p.finished(Ending::Cancelled, "").await;
    assert_eq!(board.0.lock().unwrap().len(), 1, "a cancel copies nothing");

    let mut p = pipeline(None, Vec::new()).await;
    p.graph = tokio::sync::watch::channel(Some(Graph {
        outputs: vec![Output {
            sink: Sink::Clipboard,
            steps: Vec::new(),
        }],
        ..Graph::new("s", "S", Vec::new())
    }))
    .1;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    p.passed("Two.");
    p.finished(Ending::Typed, "").await;
    assert!(p.notice().unwrap().starts_with("Not copied"));
    let entries = history::read(&path);
    assert_eq!(entries.len(), 3, "a failed copy keeps the dictation");
    assert_eq!(entries[0].delivered[0].output, "clipboard");
    assert!(!entries[0].delivered[0].ok);
    std::fs::remove_file(&path).unwrap();
}

#[tokio::test]
async fn fired_commands_are_recorded_in_history_only_for_accepted_answers() {
    let accepted = slow_provider(
        "fired-ok",
        1000,
        vec![(0, r#"{"text":"Hi\n\n","fired":["new paragraph"]}"#.into())],
    );
    let path = std::env::temp_dir().join(format!("myna-fired-{}.jsonl", std::process::id()));
    drop(std::fs::remove_file(&path));

    let mut p = pipeline(Some(accepted), vec![GraphStep::new("text.cleanup")]).await;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    assert_eq!(p.process("Hi, new paragraph.".into()).await, "Hi\n\n");
    p.finished(Ending::Typed, "").await;

    let rejected = slow_provider(
        "fired-bad",
        1000,
        vec![(
            0,
            serde_json::json!({
                "text": "way ".repeat(40),
                "fired": ["new paragraph"],
            })
            .to_string(),
        )],
    );
    let mut p = pipeline(Some(rejected), vec![GraphStep::new("text.cleanup")]).await;
    p.record_to = Some(path.clone());
    p.history.set(Some(history::DEFAULT_KEEP_SECS));
    p.prepare();
    assert_eq!(
        p.process("Hi, new paragraph.".into()).await,
        "Hi, new paragraph."
    );
    p.finished(Ending::Typed, "").await;

    let entries = history::read(&path);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].steps[0].fired, <[String; 0]>::default());
    assert!(entries[0].steps[0].skipped.is_some());
    assert_eq!(entries[1].steps[0].fired, ["new paragraph"]);
    assert!(entries[1].steps[0].skipped.is_none());
    std::fs::remove_file(&path).unwrap();
}

const SENTINEL: &str = "zebramarmalade7731 quokkafandango4482";

/// The phrase goes through a good step and a refused one with the debug tier
/// off; the parent test reads what the process wrote.
#[tokio::test]
#[ignore = "runs inside a_dictated_phrase_reaches_no_log, which reads its stderr"]
async fn the_phrase_goes_through_the_graph() {
    let tidy = vec![GraphStep::new("text.cleanup")];
    let raw = format!("um {SENTINEL}");
    let good_answer: &'static str = Box::leak(format!("Um, {SENTINEL}.").into_boxed_str());
    let mut good = pipeline(Some(provider("sentinel-good", good_answer)), tidy.clone()).await;
    assert!(good.process(raw.clone()).await.contains(SENTINEL));
    let bad_answer: &'static str = Box::leak(format!("we left {SENTINEL} behind").into_boxed_str());
    let mut bad = pipeline(Some(provider("sentinel-bad", bad_answer)), tidy).await;
    assert!(bad.process(raw).await.contains(SENTINEL));
}

#[test]
fn a_dictated_phrase_reaches_no_log() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "pipeline::tests::the_phrase_goes_through_the_graph",
            "--nocapture",
        ])
        .env_remove("MYNA_DEBUG")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stderr}{stdout}");
    assert!(
        stdout.contains("1 passed"),
        "the child ran nothing: {stdout}"
    );
    for word in SENTINEL.split(' ') {
        assert!(
            !stderr.contains(word) && !stdout.contains(word),
            "the phrase reached the log:\n{stderr}"
        );
    }
}
