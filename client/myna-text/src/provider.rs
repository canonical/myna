//! What a provider answers over `myna-text-v1`, from whatever models its
//! finder reports.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use myna_graphs::step_options::{self, TableRow};
use myna_graphs::text_wire::{Call, Capabilities, Capability, PROTOCOL, Reply, StepProgress, Task};

pub type Params = BTreeMap<String, String>;

/// Why a call was not carried out. It goes back to the daemon, which keeps
/// it out of its logs; it is never logged here.
#[derive(Debug, PartialEq)]
pub struct Refused(pub String);

/// What a model's `run` answered with: the text, and the phrases of any
/// spoken commands that fired while producing it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub text: String,
    pub fired: Vec<String>,
}

impl Output {
    pub fn text(text: String) -> Self {
        Self {
            text,
            fired: Vec::new(),
        }
    }
}

impl From<String> for Output {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

/// One loadable model. Building one is cheap; whatever is slow to load
/// waits for the first `warm` or `run`.
pub trait Model: Send {
    fn capability(&self) -> Capability;
    fn warm(&mut self, params: &Params, deadline: Instant) -> Result<(), Refused>;

    /// What the model is called to the user, where Settings lists it.
    fn title(&self) -> Option<String> {
        None
    }

    /// The shipped rows of the tables this model's task declares with
    /// `rows_from: data`: option key, then rows by language tag.
    fn option_rows(&self) -> Vec<(String, BTreeMap<String, Vec<TableRow>>)> {
        Vec::new()
    }
    fn run(&mut self, text: &str, params: &Params, deadline: Instant) -> Result<Output, Refused>;

    /// `run`, for a model that reports what it is doing as it goes. `report`
    /// says whether the daemon is still listening: once it is not (the user
    /// skipped the step) the model should stop. One that never reports
    /// cannot know, and runs on to its deadline.
    fn run_reporting(
        &mut self,
        text: &str,
        params: &Params,
        deadline: Instant,
        _report: &mut dyn FnMut(StepProgress) -> bool,
    ) -> Result<Output, Refused> {
        self.run(text, params, deadline)
    }
}

pub type Find = Box<dyn Fn() -> Vec<Box<dyn Model>> + Send + Sync>;

/// How long a `warm` may take; the call names no deadline.
const WARM_WITHIN: Duration = Duration::from_secs(30);

/// A request line longer than this is refused and the connection dropped:
/// a whole dictation is a few kilobytes.
const MAX_LINE: u64 = 1 << 20;

struct Entry {
    capability: Capability,
    /// The model's title and shipped rows, read when it was found: a model
    /// is locked for as long as it loads or runs.
    title: Option<String>,
    rows: Vec<(String, BTreeMap<String, Vec<TableRow>>)>,
    model: Arc<Mutex<Box<dyn Model>>>,
}

/// What a provider could serve: its tasks and every model it ships a
/// manifest for, installed or not.
#[derive(Debug, Default)]
pub struct Catalog {
    pub tasks: Vec<Task>,
    pub models: Vec<Capability>,
}

/// Offer a model as a choice of every option that lists the installed
/// models of its task.
fn list_model(options: &mut [step_options::OptionSpec], id: &str, title: &str) {
    for option in options {
        if option.choices_from == "models" {
            option.choices.push(step_options::Choice {
                value: id.to_owned(),
                label: title.to_owned(),
                help: String::new(),
            });
        }
        list_model(&mut option.options, id, title);
    }
}

pub struct Provider {
    find: Find,
    catalog: Catalog,
    models: Mutex<Vec<Arc<Entry>>>,
}

impl std::fmt::Debug for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Provider").finish_non_exhaustive()
    }
}

impl Provider {
    pub fn new(find: Find, catalog: Catalog) -> Self {
        Self {
            find,
            catalog,
            models: Mutex::default(),
        }
    }

    /// The installed models, then the catalog's others.
    fn capabilities(&self) -> Capabilities {
        let mut models: Vec<Capability> = self
            .refresh()
            .iter()
            .map(|e| e.capability.clone())
            .collect();
        let installed: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
        let others = self.catalog.models.iter();
        models.extend(others.filter(|m| !installed.contains(&m.id)).cloned());
        let mut tasks = self.catalog.tasks.clone();
        self.fill_rows(&mut tasks);
        Capabilities {
            protocol: PROTOCOL.into(),
            models,
            tasks,
        }
    }

    /// Hands each table option declared `rows_from: data` the rows its
    /// installed model ships, so Settings reads them from the provider.
    fn fill_rows(&self, tasks: &mut [Task]) {
        let models = self.models.lock().unwrap_or_else(PoisonError::into_inner);
        for entry in models.iter() {
            let task = tasks.iter_mut().find(|t| t.task == entry.capability.task);
            let Some(task) = task else { continue };
            let label = Some(entry.capability.label.clone()).filter(|l| !l.is_empty());
            let id = &entry.capability.id;
            let title = match entry.title.clone().or(label) {
                Some(name) if name != *id => format!("{name} \u{b7} {id}"),
                _ => id.clone(),
            };
            list_model(&mut task.options, &entry.capability.id, &title);
            for (key, by_language) in &entry.rows {
                if let Some(option) = step_options::find_mut(&mut task.options, key) {
                    option.rows = by_language.clone();
                }
            }
        }
    }

    /// Asks the finder afresh, so a model installed while the provider runs
    /// is offered without a restart. A model already known stays, warm.
    fn refresh(&self) -> Vec<Arc<Entry>> {
        let found = (self.find)();
        let mut models = self.models.lock().unwrap_or_else(PoisonError::into_inner);
        *models = found
            .into_iter()
            .map(|model| {
                let capability = model.capability();
                let known = models.iter().find(|e| e.capability == capability);
                known.cloned().unwrap_or_else(|| {
                    Arc::new(Entry {
                        capability,
                        title: model.title(),
                        rows: model.option_rows(),
                        model: Arc::new(Mutex::new(model)),
                    })
                })
            })
            .collect();
        models.clone()
    }

    fn entry(&self, id: &str, task: &str) -> Option<Arc<Entry>> {
        let known = |models: &[Arc<Entry>]| {
            let found = models.iter().find(|e| e.capability.id == id);
            found.filter(|e| e.capability.task == task).cloned()
        };
        let models = self
            .models
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        known(&models).or_else(|| known(&self.refresh()))
    }

    /// Runs `op` on the model a call names, once its params are covered.
    fn with(
        &self,
        id: &str,
        task: &str,
        params: &Params,
        options: &Params,
        op: impl FnOnce(&mut dyn Model, &Params) -> Result<Option<Output>, Refused>,
    ) -> Result<Option<Output>, Refused> {
        let entry = self
            .entry(id, task)
            .ok_or_else(|| Refused("no such model".into()))?;
        let covered = params.iter().all(|(key, value)| {
            let allowed = entry.capability.covers.get(key);
            allowed.is_some_and(|values| values.contains(value))
        });
        if !covered {
            return Err(Refused("not covered".into()));
        }
        // A hand-edited keyfile must not reach a model unchecked: the page
        // refuses these values, and so does the provider.
        let declared = self.catalog.tasks.iter().find(|t| t.task == task);
        let language = params.get("language").map_or("", String::as_str);
        let options = &declared.map_or_else(
            || options.clone(),
            |t| step_options::for_language(&t.options, options, language),
        );
        if declared.is_some_and(|t| step_options::refusal(&t.options, options).is_some()) {
            return Err(Refused("invalid setting".into()));
        }
        let listed = declared
            .iter()
            .flat_map(|t| step_options::leaves(&t.options));
        for option in listed.filter(|o| o.choices_from == "models") {
            let installed = |chosen: &String| {
                let known = self.models.lock().unwrap_or_else(PoisonError::into_inner);
                known
                    .iter()
                    .any(|e| e.capability.task == task && e.capability.id == *chosen)
            };
            if options
                .get(&option.key)
                .is_some_and(|chosen| !installed(chosen))
            {
                return Err(Refused("invalid setting".into()));
            }
        }
        // The call's own parameters win over a step's setting of the same name.
        let mut merged = options.clone();
        merged.extend(params.clone());
        let mut model = entry.model.lock().unwrap_or_else(PoisonError::into_inner);
        op(model.as_mut(), &merged)
    }

    /// The reply to one request line. Logs what was asked of which model,
    /// how it ended and how long it took; never the text.
    pub fn handle(&self, line: &str) -> String {
        self.handle_reporting(line, &mut |_| true)
    }

    /// `handle`, handing each line of progress a model reports to `said`
    /// before the reply, if the daemon asked for them.
    pub fn handle_reporting(&self, line: &str, said: &mut dyn FnMut(String) -> bool) -> String {
        let started = Instant::now();
        let call = serde_json::from_str::<Call>(line);
        let (op, model, reply) = match call {
            Err(_) => (
                "?",
                String::new(),
                Err(Refused("unreadable request".into())),
            ),
            Ok(Call::Capabilities) => {
                let caps = self.capabilities();
                #[expect(
                    clippy::expect_used,
                    reason = "derived Serialize on Capabilities cannot fail"
                )]
                let line = serde_json::to_string(&caps).expect("capabilities serialise");
                myna_core::info_log!("text", "capabilities: {} models", caps.models.len());
                return line;
            }
            Ok(Call::Warm {
                model,
                task,
                params,
                options,
            }) => {
                let deadline = started + WARM_WITHIN;
                let warmed = self.with(&model, &task, &params, &options, |m, params| {
                    m.warm(params, deadline).map(|()| None)
                });
                ("warm", model, warmed)
            }
            Ok(Call::Run {
                model,
                task,
                params,
                options,
                text,
                deadline_ms,
                progress,
            }) => {
                let deadline = started + Duration::from_millis(deadline_ms);
                let ran = self.with(&model, &task, &params, &options, |m, params| {
                    let mut report = |step: StepProgress| {
                        let line = Reply {
                            progress: Some(step),
                            ..Default::default()
                        };
                        #[expect(
                            clippy::expect_used,
                            reason = "derived Serialize on Reply cannot fail"
                        )]
                        let serialized = serde_json::to_string(&line).expect("a reply serialises");
                        !progress || said(serialized)
                    };
                    m.run_reporting(&text, params, deadline, &mut report)
                        .map(Some)
                });
                ("run", model, ran)
            }
        };
        let reply = match reply {
            Ok(Some(out)) => Reply {
                text: Some(out.text),
                fired: out.fired,
                ..Default::default()
            },
            Ok(None) => Reply::default(),
            Err(Refused(why)) => Reply {
                error: Some(why),
                ..Default::default()
            },
        };
        let outcome = match (&reply.text, &reply.error) {
            (_, Some(_)) => "refused",
            (Some(_), _) => "text",
            _ => "ok",
        };
        let ms = started.elapsed().as_millis();
        myna_core::info_log!("text", "{op} {model} -> {outcome} in {ms} ms");
        #[expect(clippy::expect_used, reason = "derived Serialize on Reply cannot fail")]
        serde_json::to_string(&reply).expect("a reply serialises")
    }
}

/// Answers every connection on its own thread until the listener fails.
pub fn serve(listener: &UnixListener, provider: &Arc<Provider>) -> std::io::Result<()> {
    loop {
        let (stream, _) = listener.accept()?;
        let provider = Arc::clone(provider);
        std::thread::spawn(move || connection(&stream, &provider));
    }
}

fn connection(stream: &UnixStream, provider: &Provider) {
    let mut reader = BufReader::new(stream);
    let mut writer = stream;
    loop {
        let mut line = Vec::new();
        match (&mut reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let too_long =
            !line.ends_with(b"\n") && u64::try_from(line.len()).unwrap_or(u64::MAX) > MAX_LINE;
        let reply = match std::str::from_utf8(&line) {
            _ if too_long => r#"{"error":"request too long"}"#.to_owned(),
            Ok(line) => provider.handle_reporting(line, &mut |said| {
                (&*stream).write_all(format!("{said}\n").as_bytes()).is_ok()
            }),
            Err(_) => r#"{"error":"unreadable request"}"#.to_owned(),
        };
        if writer.write_all(format!("{reply}\n").as_bytes()).is_err() || too_long {
            return;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Upper-cases what it is given and counts its warms.
    pub(crate) struct Shout {
        pub id: &'static str,
        pub warmed: Arc<Mutex<u32>>,
    }

    impl Model for Shout {
        fn capability(&self) -> Capability {
            Capability {
                id: self.id.into(),
                task: "text.shout".into(),
                class: "edit".into(),
                covers: BTreeMap::from([("language".into(), vec!["en".into()])]),
                latency_ms: Some(1),
                quality: Some(0.5),
                ..Default::default()
            }
        }

        fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
            *self.warmed.lock().unwrap() += 1;
            Ok(())
        }

        fn run(&mut self, text: &str, _: &Params, _: Instant) -> Result<Output, Refused> {
            Ok(Output::text(text.to_uppercase()))
        }
    }

    /// Says what it is doing before it answers.
    struct Chatty;

    impl Model for Chatty {
        fn capability(&self) -> Capability {
            Capability {
                id: "chatty".into(),
                task: "text.shout".into(),
                class: "edit".into(),
                ..Default::default()
            }
        }

        fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
            Ok(())
        }

        fn run(&mut self, text: &str, _: &Params, _: Instant) -> Result<Output, Refused> {
            Ok(Output::text(text.to_owned()))
        }

        fn run_reporting(
            &mut self,
            text: &str,
            _: &Params,
            _: Instant,
            report: &mut dyn FnMut(StepProgress) -> bool,
        ) -> Result<Output, Refused> {
            for (status, percent) in [("Thinking", 10), ("Waiting for approval", 50)] {
                let listening = report(StepProgress {
                    status: status.into(),
                    percent: Some(percent),
                });
                if !listening {
                    return Err(Refused("stopped".into()));
                }
            }
            Ok(Output::text(text.to_owned()))
        }
    }

    fn one(model: impl Model + 'static) -> Vec<Box<dyn Model>> {
        vec![Box::new(model)]
    }

    #[test]
    fn progress_comes_before_the_reply_only_when_it_was_asked_for() {
        let find = Box::new(|| one(Chatty));
        let provider = Provider::new(find, Catalog::default());
        assert!(format!("{provider:?}").contains("Provider"));
        let run = |progress: &str| {
            format!(
                r#"{{"op":"run","model":"chatty","task":"text.shout","text":"hi","deadline_ms":100{progress}}}"#
            )
        };
        let (mut said, mut asked) = (Vec::new(), Vec::new());
        let reply = provider.handle_reporting(&run(""), &mut |l| {
            said.push(l);
            true
        });
        assert_eq!((said.len(), reply.as_str()), (0, r#"{"text":"hi"}"#));
        let reply = provider.handle_reporting(&run(r#","progress":true"#), &mut |l| {
            asked.push(l);
            true
        });
        assert_eq!(reply, r#"{"text":"hi"}"#);
        assert_eq!(
            asked,
            [
                r#"{"progress":{"status":"Thinking","percent":10}}"#,
                r#"{"progress":{"status":"Waiting for approval","percent":50}}"#,
            ]
        );
    }

    /// Loads until let go, as a big model's first warm does.
    struct Loading(Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>);

    impl Model for Loading {
        fn capability(&self) -> Capability {
            Capability {
                id: "loading".into(),
                task: "text.shout".into(),
                class: "edit".into(),
                ..Default::default()
            }
        }

        fn title(&self) -> Option<String> {
            Some("Big model".into())
        }

        fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
            if let Some((started, go)) = self.0.take() {
                started.send(()).unwrap();
                go.recv().unwrap();
            }
            Ok(())
        }

        fn run(&mut self, text: &str, _: &Params, _: Instant) -> Result<Output, Refused> {
            Ok(Output::text(text.to_owned()))
        }
    }

    /// The daemon gives a provider two seconds to say what it serves: a
    /// model that takes longer to load must not hold that answer up.
    #[test]
    fn what_it_serves_is_said_while_a_model_loads() {
        let (started, loading) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel();
        let once = Mutex::new(Some((started, wait)));
        let find = Box::new(move || {
            let model = Loading(once.lock().unwrap().take());
            one(model)
        });
        let provider = Arc::new(Provider::new(find, Catalog::default()));
        let warm = r#"{"op":"warm","model":"loading","task":"text.shout"}"#;
        let warming = std::thread::spawn({
            let provider = Arc::clone(&provider);
            move || provider.handle(warm)
        });
        loading.recv_timeout(Duration::from_secs(5)).unwrap();
        let (said, answer) = std::sync::mpsc::channel();
        std::thread::spawn({
            let provider = Arc::clone(&provider);
            move || said.send(provider.handle(r#"{"op":"capabilities"}"#))
        });
        let caps = answer.recv_timeout(Duration::from_secs(1));
        go.send(()).unwrap();
        assert_eq!(warming.join().unwrap(), "{}");
        let caps = caps.expect("the answer waited for the model to load");
        assert!(caps.contains(r#""id":"loading""#), "{caps}");
    }

    #[test]
    fn a_model_is_told_when_the_daemon_has_hung_up_and_stops() {
        let find = Box::new(|| one(Chatty));
        let provider = Provider::new(find, Catalog::default());
        let call = r#"{"op":"run","model":"chatty","task":"text.shout","text":"hi","deadline_ms":100,"progress":true}"#;
        let mut lines = 0;
        let reply = provider.handle_reporting(call, &mut |_| {
            lines += 1;
            false
        });
        assert_eq!((lines, reply.as_str()), (1, r#"{"error":"stopped"}"#));
    }

    fn provider(warmed: &Arc<Mutex<u32>>) -> Provider {
        let warmed = Arc::clone(warmed);
        let find = Box::new(move || {
            one(Shout {
                id: "shout",
                warmed: Arc::clone(&warmed),
            })
        });
        Provider::new(find, Catalog::default())
    }

    fn run(text: &str, language: &str) -> String {
        format!(
            r#"{{"op":"run","model":"shout","task":"text.shout","params":{{"language":"{language}"}},"text":"{text}","deadline_ms":100}}"#
        )
    }

    #[test]
    fn a_provider_lists_runs_and_refuses_what_it_does_not_cover() {
        let warmed = Arc::default();
        let provider = provider(&warmed);
        let caps: Capabilities =
            serde_json::from_str(&provider.handle(r#"{"op":"capabilities"}"#)).unwrap();
        assert_eq!((caps.protocol.as_str(), caps.models.len()), (PROTOCOL, 1));
        assert_eq!(provider.handle(&run("hi", "en")), r#"{"text":"HI"}"#);
        assert_eq!(
            provider.handle(&run("hi", "fr")),
            r#"{"error":"not covered"}"#
        );
        let other = r#"{"op":"warm","model":"whisper","task":"text.shout"}"#;
        assert_eq!(provider.handle(other), r#"{"error":"no such model"}"#);
        assert_eq!(provider.handle("{"), r#"{"error":"unreadable request"}"#);
    }

    /// A model that answers with the parameters it was given.
    struct Echo;

    impl Model for Echo {
        fn capability(&self) -> Capability {
            Capability {
                id: "echo".into(),
                label: "Echo, for tests".into(),
                task: "text.echo".into(),
                covers: BTreeMap::from([(
                    "language".into(),
                    vec!["en".into(), "fr".into(), "de".into()],
                )]),
                ..Default::default()
            }
        }
        fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
            Ok(())
        }
        fn run(&mut self, _: &str, params: &Params, _: Instant) -> Result<Output, Refused> {
            Ok(Output::text(format!("{params:?}")))
        }
        fn option_rows(&self) -> Vec<(String, BTreeMap<String, Vec<TableRow>>)> {
            let row = TableRow {
                group: "g".into(),
                cells: vec!["a".into(), "b".into()],
            };
            vec![("table".into(), BTreeMap::from([("en".into(), vec![row])]))]
        }
    }

    fn echoing() -> Provider {
        let options: Vec<step_options::OptionSpec> = serde_json::from_str(
            r#"[{"key":"n","type":"number","label":"N","max":3},
                {"key":"table","type":"table","label":"T","rows_from":"data",
                 "columns":[{"key":"a","label":"A"},{"key":"b","label":"B"}]}]"#,
        )
        .unwrap();
        let tasks = vec![Task {
            task: "text.echo".into(),
            options,
            ..Default::default()
        }];
        let find = Box::new(|| one(Echo));
        Provider::new(
            find,
            Catalog {
                tasks,
                models: Vec::new(),
            },
        )
    }

    #[test]
    fn a_steps_settings_reach_the_model_and_the_calls_own_parameters_win() {
        let provider = echoing();
        let call = |options: &str| {
            format!(
                r#"{{"op":"run","model":"echo","task":"text.echo","params":{{"language":"en"}},"options":{options},"text":"x","deadline_ms":100}}"#
            )
        };
        let said = provider.handle(&call(r#"{"n":"2","language":"fr"}"#));
        assert_eq!(said, r#"{"text":"{\"language\": \"en\", \"n\": \"2\"}"}"#);
        let said = provider.handle(&call("{}"));
        assert_eq!(said, r#"{"text":"{\"language\": \"en\"}"}"#);
    }

    #[test]
    fn a_table_difference_applies_only_in_the_language_it_was_made_in() {
        let provider = echoing();
        let call = |language: &str, options: &str| {
            format!(
                r#"{{"op":"run","model":"echo","task":"text.echo","params":{{"language":"{language}"}},"options":{options},"text":"x","deadline_ms":100}}"#
            )
        };
        let own = r#"{"table.en":"a = c","table.fr":"a = d","table":"a = old"}"#;
        let said = provider.handle(&call("en", own));
        assert_eq!(
            said,
            r#"{"text":"{\"language\": \"en\", \"table\": \"a = c\"}"}"#
        );
        let said = provider.handle(&call("fr", own));
        assert_eq!(
            said,
            r#"{"text":"{\"language\": \"fr\", \"table\": \"a = d\"}"}"#
        );
        let said = provider.handle(&call("de", own));
        assert_eq!(said, r#"{"text":"{\"language\": \"de\"}"}"#);
        let bad = r#"{"table.fr":"what"}"#;
        assert!(provider.handle(&call("en", bad)).starts_with(r#"{"text""#));
    }

    #[test]
    fn a_setting_its_option_refuses_never_reaches_the_model() {
        let provider = echoing();
        let call = r#"{"op":"run","model":"echo","task":"text.echo","params":{"language":"en"},"options":{"n":"9"},"text":"x","deadline_ms":100}"#;
        assert_eq!(provider.handle(call), r#"{"error":"invalid setting"}"#);
        let warm = call.replace(r#""op":"run""#, r#""op":"warm""#);
        assert_eq!(provider.handle(&warm), r#"{"error":"invalid setting"}"#);
    }

    #[test]
    fn a_model_choice_lists_the_installed_models_and_refuses_one_that_is_not() {
        let options: Vec<step_options::OptionSpec> = serde_json::from_str(
            r#"[{"key":"model","type":"choice","label":"Model","choices_from":"models"}]"#,
        )
        .unwrap();
        let tasks = vec![Task {
            task: "text.echo".into(),
            options,
            ..Default::default()
        }];
        let find = Box::new(|| one(Echo));
        let provider = Provider::new(
            find,
            Catalog {
                tasks,
                models: Vec::new(),
            },
        );
        let caps: Capabilities =
            serde_json::from_str(&provider.handle(r#"{"op":"capabilities"}"#)).unwrap();
        let choices = &caps.tasks[0].options[0].choices;
        assert_eq!(
            (choices[0].value.as_str(), choices[0].label.as_str()),
            ("echo", "Echo, for tests \u{b7} echo")
        );
        let call = |chosen: &str| {
            format!(
                r#"{{"op":"run","model":"echo","task":"text.echo","params":{{"language":"en"}},"options":{{"model":"{chosen}"}},"text":"x","deadline_ms":100}}"#
            )
        };
        assert!(provider.handle(&call("echo")).starts_with(r#"{"text""#));
        assert_eq!(
            provider.handle(&call("gone")),
            r#"{"error":"invalid setting"}"#
        );
    }

    #[test]
    fn a_table_option_is_served_with_the_rows_its_model_ships() {
        let provider = echoing();
        let caps: Capabilities =
            serde_json::from_str(&provider.handle(r#"{"op":"capabilities"}"#)).unwrap();
        let table = &caps.tasks[0].options[1];
        assert_eq!(table.rows["en"][0].cells, ["a", "b"]);
        assert!(caps.tasks[0].options[0].rows.is_empty());
    }

    #[test]
    fn the_catalog_adds_what_is_not_installed_and_the_tasks() {
        let shipped = |id: &str| Capability {
            id: id.into(),
            install: Some(format!("model-{id}")),
            ..Default::default()
        };
        let tasks = vec![Task {
            task: "text.shout".into(),
            label: "Shout".into(),
            description: "Says it louder.".into(),
            ..Default::default()
        }];
        let find = Box::new(|| {
            let warmed = Arc::default();
            one(Shout {
                id: "shout",
                warmed,
            })
        });
        let catalog = Catalog {
            tasks: tasks.clone(),
            models: vec![shipped("shout"), shipped("whisper")],
        };
        let caps = Provider::new(find, catalog).capabilities();
        let listed: Vec<_> = caps
            .models
            .iter()
            .map(|m| (&*m.id, m.install.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [("shout", None), ("whisper", Some("model-whisper"))]
        );
        assert_eq!(caps.tasks, tasks);
    }

    #[test]
    fn a_model_found_again_stays_warm_and_is_found_without_a_capabilities_call() {
        let warmed = Arc::default();
        let provider = provider(&warmed);
        let warm = r#"{"op":"warm","model":"shout","task":"text.shout"}"#;
        assert_eq!(provider.handle(warm), "{}");
        provider.handle(r#"{"op":"capabilities"}"#);
        let models = provider.models.lock().unwrap().clone();
        provider.handle(r#"{"op":"capabilities"}"#);
        let again = provider.models.lock().unwrap().clone();
        assert!(Arc::ptr_eq(&models[0], &again[0]));
        assert_eq!(*warmed.lock().unwrap(), 1);
    }

    #[test]
    fn a_connection_answers_line_by_line_and_drops_an_overlong_one() {
        let warmed = Arc::default();
        let provider = provider(&warmed);
        let (client, server) = UnixStream::pair().unwrap();
        let handle = std::thread::spawn(move || connection(&server, &provider));
        let mut writer = &client;
        writer
            .write_all(format!("{}\n{}\n", run("a", "en"), run("b", "en")).as_bytes())
            .unwrap();
        let mut lines = BufReader::new(&client).lines();
        assert_eq!(lines.next().unwrap().unwrap(), r#"{"text":"A"}"#);
        assert_eq!(lines.next().unwrap().unwrap(), r#"{"text":"B"}"#);
        let long = vec![b'x'; usize::try_from(MAX_LINE).unwrap() + 2];
        writer.write_all(&long).unwrap();
        assert_eq!(
            lines.next().unwrap().unwrap(),
            r#"{"error":"request too long"}"#
        );
        handle.join().unwrap();
    }

    struct Firing;

    impl Model for Firing {
        fn capability(&self) -> Capability {
            Capability {
                id: "firing".into(),
                task: "text.punctuation".into(),
                class: "edit".into(),
                ..Default::default()
            }
        }

        fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
            Ok(())
        }

        fn run(&mut self, text: &str, _: &Params, _: Instant) -> Result<Output, Refused> {
            if text.contains("new line") {
                Ok(Output {
                    text: text.replace("new line", "\n"),
                    fired: vec!["new line".into()],
                })
            } else {
                Ok(Output::text(text.to_owned()))
            }
        }
    }

    #[test]
    fn fired_commands_travel_in_the_reply_and_are_omitted_when_none_fired() {
        let provider = Provider::new(Box::new(|| one(Firing)), Catalog::default());
        let call = |text: &str| {
            format!(
                r#"{{"op":"run","model":"firing","task":"text.punctuation","text":"{text}","deadline_ms":100}}"#
            )
        };
        assert_eq!(
            provider.handle(&call("a new line b")),
            r#"{"text":"a \n b","fired":["new line"]}"#
        );
        assert_eq!(provider.handle(&call("plain")), r#"{"text":"plain"}"#);
    }
}
