//! Per-graph caption follower task and session lifecycle.

use std::sync::Arc;
use std::time::Duration;

use gettextrs::gettext;
use tokio::sync::{mpsc, watch};

use myna_audio::{AudioNode, Resolved, Target, TargetKind, resolve};
use myna_core::Segment;
use myna_core::diarization::{SpeakerTurn, align_caption_turns, words_said};
use myna_core::transcript::{Revisions, Transcript, push_words};
use myna_graphs::graphs::{Graph, Sink};
use myna_orchestrator::{BackendError, OrchestratorEvent, SessionOutcome};

use crate::captions_file::Lines;
use crate::captions_speech::Reader;
use crate::captions_steps::{Steps, closed_sentences};
use crate::controller::Session;

use super::labels::Labels;
use super::{
    Board, Caption, CaptionSessions, SOUND, Status, Task, Timing, describe, names, present,
    refusal, running,
};

/// How one session ended.
enum End {
    /// Its source went away; the transcript is kept.
    SourceGone,
    /// Its source sent no audio: a paused video, a call on mute. Not a
    /// failure: it is waited for.
    Quiet,
    /// Rotated or ended by the backend.
    Finished,
    Failed(String),
    /// The model does not fit free memory. Trying again in seconds changes
    /// nothing, so it is said once and waited out until the sources move.
    Refused(String),
}

/// Everything one graph's task keeps.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent captions stream tracking flags"
)]
struct Follow {
    graph: Graph,
    /// The setup as it is edited, where a session in progress can go on.
    edits: watch::Receiver<Graph>,
    /// Counts what changed beside the session, for [`Follow::apply`].
    bump: watch::Sender<u64>,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
    transcript: Transcript,
    items: u32,
    /// The source has been quiet: its status stays waiting until audio
    /// flows again, however many sessions that takes.
    quiet: bool,
    /// Sound is flowing, as the caption says.
    playing: bool,
    /// A session found no audio on a node that said it was running: the next
    /// waits for the node to stop and run again.
    rearm: bool,
    /// What the caption last said, so a change of `playing` can say it again.
    said: Option<(Status, String)>,
    /// How committed words are laid out: in the files, unless `labels` does
    /// that, and for the voice.
    lines: Lines,
    /// Names who said each line in the files, with speaker labels on. The
    /// steps' answers have no times to tell speakers by, so not with steps.
    labels: Option<Labels>,
    /// The name of the stream being followed, empty when none is.
    stream: String,
    /// Why the last save failed, said beside the captions and in `save`.
    notice: String,
    /// The graph's steps, run on what is heard; none when it has none.
    steps: Option<Steps>,
    /// The source is gone and its session is saying its last words.
    draining: bool,
    /// The source went since the words shown were heard: the next session
    /// starts with an empty box.
    stale: bool,
    /// Reads the finished sentences aloud, when the setup has Read aloud.
    speech: Option<Reader>,
    /// Passes on what `speech` has to say.
    spoke: Option<Task>,
    /// The language the speech model last reported.
    heard: Option<String>,
    /// Timed words received from the speech backend when speaker labels are on.
    timed_words: Vec<Segment>,
    /// Words that left the caption since it was last shown.
    left: String,
    /// Latest speaker turns from the live diarization provider (RAM-only).
    speaker_turns: Vec<SpeakerTurn>,
}

/// Count every change of `from` on `bump`, so one wait covers all that can
/// change beside a session: the steps, the voice and the setup itself.
fn forward<T: Send + Sync + 'static>(
    mut from: watch::Receiver<T>,
    bump: &watch::Sender<u64>,
) -> Task {
    let bump = bump.clone();
    Task(tokio::spawn(async move {
        while from.changed().await.is_ok() {
            bump.send_modify(|n| *n += 1);
        }
    }))
}

pub(super) async fn follow(
    edits: watch::Receiver<Graph>,
    nodes: watch::Receiver<Vec<AudioNode>>,
    sessions: Arc<dyn CaptionSessions>,
    board: Board,
    timing: Timing,
) {
    let (bump, mut answers) = watch::channel(0);
    let _edited = forward(edits.clone(), &bump);
    let mut run = Follow::new(edits, nodes, sessions, board, timing, bump);
    if let Some(why) = refusal(&run.graph.source) {
        run.show(Status::Unavailable, why);
        std::future::pending::<()>().await;
    }
    let _stepped = run.init_pipeline();
    loop {
        let Some(target) = run.await_flowing_target(&mut answers).await else {
            return;
        };
        if !run.handle_session_end(target, &mut answers).await {
            return;
        }
    }
}

impl Follow {
    fn new(
        mut edits: watch::Receiver<Graph>,
        nodes: watch::Receiver<Vec<AudioNode>>,
        sessions: Arc<dyn CaptionSessions>,
        board: Board,
        timing: Timing,
        bump: watch::Sender<u64>,
    ) -> Self {
        let graph = edits.borrow_and_update().clone();
        Self {
            graph,
            edits,
            bump,
            nodes,
            sessions,
            board,
            timing,
            transcript: Transcript::default(),
            items: 0,
            quiet: false,
            playing: false,
            rearm: false,
            said: None,
            lines: Lines::default(),
            labels: None,
            stream: String::new(),
            notice: String::new(),
            steps: None,
            draining: false,
            stale: false,
            speech: None,
            spoke: None,
            heard: None,
            timed_words: Vec::new(),
            left: String::new(),
            speaker_turns: Vec::new(),
        }
    }

    /// Start the voice and the steps the setup has; the task passes on the
    /// steps' answers.
    fn init_pipeline(&mut self) -> Option<Task> {
        self.init_speech();
        let processor = self.sessions.processor(&self.graph);
        if processor.holds() {
            let german = self.graph.steps.iter().any(|step| {
                step.on && step.params.get("to").is_some_and(|to| to.starts_with("de"))
            });
            self.steps = Some(Steps::spawn(processor, german));
        }
        self.labels = (self.graph.speaker_labels && self.steps.is_none()).then(Labels::default);
        let updates = self.steps.as_ref().map(Steps::updates)?;
        Some(forward(updates, &self.bump))
    }

    fn init_speech(&mut self) {
        self.speech = speaks(&self.graph)
            .then(|| self.sessions.speaker())
            .flatten()
            .map(|speaker| Reader::new(self.graph.clone(), speaker));
        self.spoke = self
            .speech
            .as_ref()
            .map(|speech| forward(speech.updates(), &self.bump));
    }

    /// Take on an edit that leaves what is heard alone: the words go on, to
    /// where they go now.
    fn adopt(&mut self, edited: Graph) {
        let was = std::mem::replace(&mut self.graph, edited);
        if speaks(&was) != speaks(&self.graph) || was.voice != self.graph.voice {
            if self.speech.take().is_some() {
                if let Some(speaker) = self.sessions.speaker() {
                    speaker.hush();
                }
            }
            self.init_speech();
        }
        // Why the last save failed may be about a file that is gone.
        if was.outputs != self.graph.outputs {
            self.notice.clear();
        }
    }

    async fn await_flowing_target(&mut self, answers: &mut watch::Receiver<u64>) -> Option<Target> {
        loop {
            let snapshot = self.nodes.borrow_and_update().clone();
            let target = match resolve(&snapshot, &self.graph.source) {
                Resolved::Node(target) => target,
                Resolved::Default | Resolved::Gone => {
                    self.stream.clear();
                    self.stale = true;
                    self.wait_for_play();
                    if !self.moved(answers).await {
                        return None;
                    }
                    continue;
                }
            };
            // No model session while nothing plays: it would load a model for
            // silence, and show a box for nothing.
            let flowing = running(&snapshot, &target);
            if !flowing {
                self.rearm = false;
            }
            if !flowing || self.rearm {
                self.stream = stream_of(&snapshot, &target);
                self.wait_for_play();
                if !self.moved(answers).await {
                    return None;
                }
                continue;
            }
            return Some(target);
        }
    }

    async fn handle_session_end(
        &mut self,
        target: Target,
        answers: &mut watch::Receiver<u64>,
    ) -> bool {
        match self.session(target.clone(), answers).await {
            End::SourceGone => {}
            End::Quiet => {
                self.quiet = true;
                self.rearm = true;
                self.wait_for_play();
            }
            End::Finished => self.pause(self.timing.gap, answers).await,
            End::Failed(message) => {
                self.playing = running(&self.nodes.borrow(), &target);
                self.show(Status::Failed, message);
                self.pause(self.timing.retry, answers).await;
            }
            End::Refused(message) => {
                self.playing = running(&self.nodes.borrow(), &target);
                self.show(Status::Failed, message);
                return self.moved(answers).await;
            }
        }
        true
    }
    /// Wait for the nodes to change, settling the steps' answers meanwhile;
    /// false when they are gone for good.
    async fn moved(&mut self, answers: &mut watch::Receiver<u64>) -> bool {
        loop {
            tokio::select! {
                changed = self.nodes.changed() => return changed.is_ok(),
                Ok(()) = answers.changed() => self.apply(),
            }
        }
    }

    /// Wait `for_how_long`, settling the steps' answers meanwhile.
    async fn pause(&mut self, for_how_long: Duration, answers: &mut watch::Receiver<u64>) {
        let end = tokio::time::sleep(for_how_long);
        tokio::pin!(end);
        loop {
            tokio::select! {
                () = &mut end => return,
                Ok(()) = answers.changed() => self.apply(),
            }
        }
    }

    /// Take on what changed beside the session: an edit of the setup, and
    /// what the steps answered, which is shown and saved.
    fn apply(&mut self) {
        if self.edits.has_changed().unwrap_or(false) {
            let edited = self.edits.borrow_and_update().clone();
            self.adopt(edited);
        }
        if let Some(steps) = &mut self.steps {
            let text = steps.apply();
            let out = self.lines.feed(&text);
            self.write(&out);
        }
        self.say_again();
    }

    /// Nothing plays on the source: say so, and that no sound flows.
    fn wait_for_play(&mut self) {
        self.playing = false;
        let what = describe(&self.graph.source);
        self.show(
            Status::Waiting,
            gettext("Waiting for {source} to play.").replace("{source}", &what),
        );
    }

    /// Say again what was last said, as sound now flows or has stopped.
    fn set_playing(&mut self, on: bool) {
        if self.playing == on {
            return;
        }
        self.playing = on;
        self.say_again();
    }

    /// Show what there is now under the status last said.
    fn say_again(&mut self) {
        if let Some((status, message)) = self.said.clone() {
            self.show(status, message);
        }
    }

    fn show(&mut self, status: Status, message: String) {
        self.said = Some((status, message.clone()));
        let (text, stable) = match &mut self.steps {
            Some(steps) => {
                steps.draft(&self.transcript);
                steps.display(&self.transcript)
            }
            None => self.transcript.display(Revisions::Draft),
        };
        let trimmed = match &mut self.steps {
            Some(steps) => steps.take_trimmed(),
            None => self.transcript.take_trimmed(),
        };
        if !trimmed.is_empty() {
            let spent = words_said(&trimmed, &self.timed_words);
            self.timed_words.drain(..spent);
            push_words(&mut self.left, &trimmed);
        }
        let turns = if self.graph.speaker_labels && !self.speaker_turns.is_empty() && stable > 0 {
            let settled = text.get(..stable).unwrap_or("");
            align_caption_turns(settled, &self.timed_words, &self.speaker_turns)
        } else {
            Vec::new()
        };
        let caption = Caption {
            id: self.graph.id.clone(),
            name: self.graph.name.clone(),
            source: describe(&self.graph.source),
            stream: self.stream.clone(),
            status,
            message,
            text,
            stable,
            notice: self
                .steps
                .as_ref()
                .and_then(Steps::problem)
                .into_iter()
                .chain(self.speech.as_ref().and_then(Reader::problem))
                .chain((!self.notice.is_empty()).then(|| self.notice.clone()))
                .collect::<Vec<_>>()
                .join("\n"),
            save: self.notice.clone(),
            playing: self.playing,
            turns,
            overlay: self.graph.outputs.iter().any(|o| o.sink == Sink::Captions),
            past: 0,
        };
        self.board.put(caption, &std::mem::take(&mut self.left));
    }

    /// Drop the words of an earlier playback, heard and processed: they can
    /// still be scrolled back to.
    fn forget(&mut self) {
        let shown = match &self.steps {
            Some(steps) => steps.settled(),
            None => self.transcript.display(Revisions::Final).0,
        };
        push_words(&mut self.left, &shown);
        self.transcript = Transcript::default();
        self.timed_words.clear();
        self.speaker_turns.clear();
        if let Some(steps) = &mut self.steps {
            steps.clear();
        }
    }

    /// One backend session on `target`, until it ends or its source goes.
    async fn session(&mut self, target: Target, answers: &mut watch::Receiver<u64>) -> End {
        self.items += 1;
        if let Some(labels) = &mut self.labels {
            labels.begin();
        }
        if std::mem::take(&mut self.stale) {
            self.forget();
        }
        let item = self.items.to_string();
        let (events, mut heard) = mpsc::channel::<OrchestratorEvent>(64);
        let (turns_tx, mut turns_rx) = mpsc::channel::<Vec<SpeakerTurn>>(16);
        self.stream = stream_of(&self.nodes.borrow(), &target);
        let Session { run, stop, stats } =
            self.sessions
                .start_diarized(&self.graph, target.clone(), events, turns_tx);
        tokio::pin!(run);
        // Only a capture that is tapped for voice can say none was heard.
        let tapped = stats.is_some();
        let mut stats =
            stats.unwrap_or_else(|| watch::channel(myna_audio::AudioStats::default()).1);
        if let Some(steps) = &self.steps {
            steps.prepare();
        }
        let retrying = matches!(self.said, Some((Status::Failed, _)));
        if !self.quiet && !retrying {
            self.show(Status::Starting, String::new());
        }
        let (opened, mut ready) = (tokio::time::Instant::now(), false);
        let rotate = tokio::time::sleep(self.timing.rotate);
        tokio::pin!(rotate);
        let drain = tokio::time::sleep(Duration::MAX);
        tokio::pin!(drain);
        let (mut rotating, mut open, mut failure) = (false, true, None::<(String, String)>);
        let mut turns_open = self.graph.speaker_labels;
        let mut done = None;
        let mut gone = false;
        let mut refresh = tokio::time::interval(Duration::from_millis(500));
        loop {
            let due = self.labels.as_ref().and_then(Labels::due);
            tokio::select! {
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => {
                    self.write_labelled();
                    self.say_again();
                }
                turns = turns_rx.recv(), if turns_open => match turns {
                    Some(turns) => self.on_speaker_turns(turns),
                    None => turns_open = false,
                },
                event = heard.recv(), if open => match event {
                    Some(event) if tapped && stats.borrow().last_voice.is_none() && room_noise(&event) => {}
                    Some(event) => {
                        if let Some(f) = self.on_session_event(&item, event, &target, opened, &mut ready) {
                            failure.get_or_insert(f);
                        }
                    }
                    None => open = false,
                },
                result = &mut run, if done.is_none() => done = Some(result),
                () = &mut rotate, if !rotating => {
                    rotating = true;
                    stop.stop();
                    drain.as_mut().reset(tokio::time::Instant::now() + self.timing.drain);
                }
                () = &mut drain => break,
                Ok(()) = answers.changed() => self.apply(),
                _ = refresh.tick(), if self.steps.is_some() => self.on_refresh_steps(),
                Ok(()) = stats.changed(), if !self.playing => {
                    self.on_sound(stats.borrow_and_update().peak, &target);
                }
                changed = self.nodes.changed() => {
                    if changed.is_err() {
                        return End::SourceGone;
                    }
                    if self.on_nodes_changed(&target, &mut gone) && !rotating {
                        rotating = true;
                        stop.stop();
                        drain.as_mut().reset(tokio::time::Instant::now() + self.timing.drain);
                    }
                }
            }
            if done.is_some() && !open {
                break;
            }
        }
        self.finish_session(&item, &target, gone, failure, done)
    }

    fn on_speaker_turns(&mut self, turns: Vec<SpeakerTurn>) {
        if let Some(labels) = &mut self.labels {
            labels.turns(&turns);
            self.write_labelled();
        }
        self.speaker_turns = turns;
        self.say_again();
    }

    fn on_session_event(
        &mut self,
        item: &str,
        event: OrchestratorEvent,
        target: &Target,
        opened: tokio::time::Instant,
        ready: &mut bool,
    ) -> Option<(String, String)> {
        if matches!(event, OrchestratorEvent::Ready) && !*ready {
            *ready = true;
            myna_core::info_log!(
                "captions",
                "{}: session ready {} ms after it opened",
                self.graph.id,
                opened.elapsed().as_millis()
            );
        }
        let flowing = running(&self.nodes.borrow(), target);
        self.fold(item, event, flowing)
    }

    fn on_refresh_steps(&mut self) {
        if let Some(steps) = &mut self.steps {
            steps.refresh(&self.transcript);
        }
        self.say_again();
    }

    fn on_sound(&mut self, peak: f32, target: &Target) {
        if peak > SOUND && running(&self.nodes.borrow(), target) {
            if self.quiet {
                self.quiet = false;
                self.playing = true;
                self.show(Status::Listening, String::new());
            } else {
                self.set_playing(true);
            }
        }
    }

    /// Returns `true` when the source just disappeared and the session should
    /// begin draining.
    fn on_nodes_changed(&mut self, target: &Target, gone: &mut bool) -> bool {
        let now = self.nodes.borrow_and_update().clone();
        let mut should_drain = false;
        if !present(&now, target) && !*gone {
            myna_core::info_log!("captions", "{}: source gone", self.graph.id);
            *gone = true;
            self.draining = true;
            self.stale = true;
            self.stream.clear();
            self.wait_for_play();
            should_drain = true;
        }
        if !*gone && self.playing && !running(&now, target) {
            self.quiet = true;
            self.wait_for_play();
        }
        should_drain
    }

    fn finish_session(
        &mut self,
        item: &str,
        target: &Target,
        gone: bool,
        failure: Option<(String, String)>,
        done: Option<Result<SessionOutcome, BackendError>>,
    ) -> End {
        // Whatever the backend left as a draft is what was said.
        self.transcript.commit_draft(item);
        self.save(true, true);
        if let Some(labels) = &mut self.labels {
            let rest = labels.rest();
            self.write_files(&rest);
        }
        self.draining = false;
        if gone {
            self.break_line();
            return End::SourceGone;
        }
        let failure = failure.or(match done {
            Some(Ok(SessionOutcome::Failed { code, failure })) => Some((code, failure.headline)),
            Some(Err(e)) => Some((String::new(), failed(&e))),
            _ => None,
        });
        match failure {
            // The capture gave up on a source that had sound and still runs
            // (a loaded machine loses audio): listen again. Playing has to be
            // heard anew, so a stream that went silent is tried only once.
            Some((code, _))
                if code == CAPTURE_FAILED
                    && self.playing
                    && running(&self.nodes.borrow(), target) =>
            {
                self.break_line();
                self.playing = false;
                End::Finished
            }
            // The capture stopped getting audio: the app paused or went
            // quiet, which is no failure of the captions.
            Some((code, _)) if code == CAPTURE_FAILED => {
                self.break_line();
                End::Quiet
            }
            Some((code, headline)) => {
                self.break_line();
                if code == myna_core::ERROR_OUT_OF_MEMORY {
                    End::Refused(headline)
                } else {
                    End::Failed(headline)
                }
            }
            None => End::Finished,
        }
    }

    /// Fold one session event into the transcript and show it; a failure's
    /// code and headline when the event is one. Words that trail a pause
    /// (`flowing` false) are shown, but the source stays paused.
    fn fold(
        &mut self,
        item: &str,
        event: OrchestratorEvent,
        flowing: bool,
    ) -> Option<(String, String)> {
        let heard = matches!(
            event,
            OrchestratorEvent::Final(_)
                | OrchestratorEvent::Unstable(_)
                | OrchestratorEvent::Done(_)
        );
        if heard && !self.draining && flowing {
            self.playing = true;
        }
        let status = match event {
            OrchestratorEvent::Loading => Status::Starting,
            OrchestratorEvent::Final(piece) => {
                myna_core::info_log!(
                    "captions",
                    "{}: the model committed {} words",
                    self.graph.id,
                    piece.split_whitespace().count()
                );
                self.transcript.delta(item, &piece, false);
                self.save(false, true);
                Status::Listening
            }
            OrchestratorEvent::Unstable(text) => {
                self.transcript.delta(item, &text, true);
                // A voice cannot wait for the model's commit, which comes
                // every 16 s or more: sentences the drafts agree on are
                // said as soon as they are over.
                if self.speech.is_some() && self.transcript.settle_agreed(closed_sentences) {
                    self.save(false, false);
                }
                Status::Listening
            }
            OrchestratorEvent::Done(text) => {
                if self.transcript.completed(item, &text) {
                    myna_core::info_log!(
                        "captions",
                        "{}: the closing transcript did not line up with the words already saved, so it follows them",
                        self.graph.id
                    );
                }
                self.save(true, true);
                Status::Listening
            }
            OrchestratorEvent::Error { code, failure } => return Some((code, failure.headline)),
            OrchestratorEvent::Language(language) => {
                self.heard = Some(language.clone());
                if let Some(steps) = &self.steps {
                    steps.language(&language);
                }
                return None;
            }
            OrchestratorEvent::Ready | OrchestratorEvent::Transcribing => Status::Listening,
            OrchestratorEvent::Segments(segs) => {
                if self.graph.speaker_labels {
                    if let Some(labels) = &mut self.labels {
                        labels.words(&segs);
                    }
                    self.timed_words.extend(segs);
                }
                return None;
            }
            OrchestratorEvent::Snippet(_)
            | OrchestratorEvent::AudioDropped
            | OrchestratorEvent::CaptureLost { .. }
            | OrchestratorEvent::Warning { .. } => return None,
        };
        if !flowing {
            if let Some((status, message)) = self.said.clone().filter(|_| heard) {
                self.show(status, message);
            }
            return None;
        }
        // Quiet, a session's start says nothing new: only words, or the
        // audio itself, end the wait.
        if self.quiet && !heard {
            return None;
        }
        self.quiet = false;
        self.show(status, String::new());
        None
    }

    /// Append the words `committed` by the model, or settled from its drafts,
    /// since the last call to the graph's File outputs: the text the overlay
    /// was sent, a line per sentence.
    fn save(&mut self, flush: bool, committed: bool) {
        let text = self.transcript.take_committed();
        if let Some(steps) = &mut self.steps {
            steps.feed(&text, flush);
            return;
        }
        let out = self.lines.feed(&text);
        let Some(labels) = &mut self.labels else {
            self.write(&out);
            return;
        };
        labels.text(&text, committed);
        self.read_aloud(&out);
        self.write_labelled();
    }

    /// End the line in progress: what follows is not the same sentence.
    fn break_line(&mut self) {
        if let Some(steps) = &mut self.steps {
            steps.feed("", true);
        }
        let out = self.lines.end();
        let Some(labels) = &mut self.labels else {
            self.write(&out);
            return;
        };
        let last = labels.rest() + &labels.end();
        self.read_aloud(&out);
        self.write_files(&last);
    }

    /// Write the words whose speaker is now known, or that waited enough.
    fn write_labelled(&mut self) {
        if let Some(labels) = &mut self.labels {
            let out = labels.ready();
            self.write_files(&out);
        }
    }

    fn write(&mut self, out: &str) {
        self.write_files(out);
        self.read_aloud(out);
    }

    fn write_files(&mut self, out: &str) {
        let report = crate::process::deliver::write(&self.graph, out);
        if !report.delivered.is_empty() {
            self.notice = report.notice.unwrap_or_default();
        }
    }

    fn read_aloud(&mut self, out: &str) {
        let language = spoken_in(&self.graph, self.heard.as_deref());
        if let Some(speech) = &mut self.speech {
            speech.feed(out, language.as_deref());
        }
    }
}

/// Switched off or edited, a graph's task is dropped mid-session: what it
/// heard of the open sentence still reaches its files.
impl Drop for Follow {
    fn drop(&mut self) {
        self.break_line();
    }
}

fn speaks(graph: &Graph) -> bool {
    graph.outputs.iter().any(|o| o.sink == Sink::Speak)
}

/// The language the saved sentences are in: what the last step that
/// translates writes, else what the model reported, else the setup's own.
pub(super) fn spoken_in(graph: &Graph, heard: Option<&str>) -> Option<String> {
    let translated = graph
        .steps
        .iter()
        .filter(|s| s.on)
        .rev()
        .find_map(|s| s.params.get("to"))
        .map(String::as_str);
    translated
        .or(heard)
        .or(Some(graph.language.as_str()).filter(|l| !l.is_empty()))
        .map(str::to_owned)
}

/// The name of the stream `target` is, empty for a device or none.
pub(super) fn stream_of(nodes: &[AudioNode], target: &Target) -> String {
    match target.kind {
        TargetKind::Name => String::new(),
        TargetKind::Serial | TargetKind::App => nodes
            .iter()
            .filter(|n| names(n, target))
            .max_by_key(|n| (n.running, n.serial))
            .map(|n| n.media.clone())
            .unwrap_or_default(),
    }
}

/// Words a model heard in the room before any voice: not captions.
fn room_noise(event: &OrchestratorEvent) -> bool {
    let (OrchestratorEvent::Unstable(text)
    | OrchestratorEvent::Final(text)
    | OrchestratorEvent::Done(text)) = event
    else {
        return false;
    };
    myna_providers::noise::lone_interjection(text)
}

/// The code a session fails with when its capture does: for captions, the
/// source stopped sending audio (a paused video), whatever the headline.
const CAPTURE_FAILED: &str = "capture_failed";

/// What a session that never ran says.
pub(super) fn failed(e: &BackendError) -> String {
    if let BackendError::Resolve(myna_orchestrator::backend::share::ResolveError::Absent(model)) = e
    {
        gettext("This setup needs {model}, which is not connected.").replace("{model}", model)
    } else {
        e.headline()
    }
}
