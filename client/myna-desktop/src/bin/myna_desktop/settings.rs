//! Resolved startup configuration and live-reloaded daemon settings.

use std::sync::Arc;
use std::time::Duration;

use myna_desktop::dbus::SharedBus;
use myna_desktop::sound::quiet::Quiet;
use myna_desktop::{AutoStop, Live};
use myna_settings::SoundSet;

use super::Args;

/// How a press reaches the daemon.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Activation {
    /// The desktop portal owns the shortcut; the control socket stays bound
    /// as the fallback and for `--toggle`.
    #[default]
    Portal,
    /// Control socket only, poked by a desktop custom shortcut bound to
    /// `--toggle` (the `--install-shortcut` fallback).
    Control,
    /// DEBUG: Enter on stdin; injects back into the launching terminal.
    Stdin,
}

/// Everything the daemon works out for itself, resolved once at startup.
///
/// A command-line flag wins, then the user's settings value, then the
/// built-in - the backend's own mode for preedit. Activation is an argv-only
/// override: the portal is the default, `--control` selects the fallback
/// path, and `--stdin` is debug-only.
#[derive(Debug, PartialEq)]
pub(super) struct Resolved {
    pub(super) activation: Activation,
    pub(super) language: Option<String>,
    /// The user's local dictionary (GitHub issue #1), raw as read from
    /// settings - no argv override exists for this one. Normalized only at
    /// the point a `SessionConfig` is built.
    pub(super) vocabulary: Vec<String>,
    pub(super) preedit: bool,
    pub(super) mode: ModeInputs,
    pub(super) auto_stop: AutoStop,
    sounds: bool,
    history: Option<u64>,
    pub(super) sound_set: SoundSet,
    /// The processing graph in use, if any.
    graph: Option<myna_graphs::graphs::Graph>,
    /// Every saved graph: a press may run one other than the one in use.
    processing: myna_graphs::graphs::Graphs,
    /// The captions graphs switched on.
    captions: Vec<myna_graphs::graphs::Graph>,
    /// Where what the captions hear is saved, if it is.
    captions_audio: Option<std::path::PathBuf>,
    pub(super) captions_scrollback: usize,
    /// The model a graph naming none of its own runs on.
    speech_model: Option<String>,
}

impl Resolved {
    /// The models the settings name: the one a setup without its own uses and
    /// those setups choose. What a daemon that starts its engines loads.
    pub(super) fn named_models(&self) -> Vec<String> {
        let mut named: Vec<String> = self.speech_model.iter().cloned().collect();
        for graph in &self.processing.graphs {
            named.extend(graph.model.provider.clone());
        }
        named.sort();
        named.dedup();
        named
    }

    /// `backend_streams` is the backend's `Capabilities.streaming`, `None`
    /// until a press has asked it.
    pub(super) fn new(
        args: &Args,
        settings: &myna_settings::Settings,
        backend_streams: Option<bool>,
    ) -> Self {
        let activation = args.activation.unwrap_or_default();
        let mode = ModeInputs {
            choice: settings.streaming_mode,
            backend_streams,
        };
        Self {
            activation,
            language: args.language.clone().or_else(|| settings.language.clone()),
            vocabulary: settings.vocabulary.clone(),
            preedit: resolve_preedit(args.preedit, mode.effective().mode),
            mode,
            auto_stop: resolve_auto_stop(activation, settings.silence_timeout),
            sounds: settings.sounds,
            history: settings.processing_history.then_some(settings.history_keep),
            sound_set: settings.sound_set,
            graph: settings.processing.active().cloned(),
            processing: settings.processing.clone(),
            captions: myna_desktop::captions::enabled_graphs(
                &settings.processing,
                &settings.enabled_captions,
            ),
            captions_audio: settings.captions_audio.clone(),
            captions_scrollback: settings.captions_scrollback,
            speech_model: settings.speech_model.clone(),
        }
    }
}

/// What the transcription mode resolves from. They arrive separately - the
/// choice from the settings watch, the backend's mode from each press's
/// capabilities query - so [`LiveSettings`] keeps both under one lock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ModeInputs {
    pub(super) choice: Option<myna_core::StreamingMode>,
    pub(super) backend_streams: Option<bool>,
}

impl ModeInputs {
    pub(super) fn effective(self) -> myna_core::EffectiveMode {
        myna_core::effective_mode(self.choice, self.backend_streams)
    }
}

/// The session-ending policy for this activation. Only a toggle has no
/// release edge to end on: the control socket, whose every poke flips. The
/// debug stdin trigger keeps the key as the whole authority.
pub(super) fn resolve_auto_stop(activation: Activation, silence_secs: u32) -> AutoStop {
    match activation {
        Activation::Portal | Activation::Control => {
            AutoStop::toggle(Duration::from_secs(u64::from(silence_secs)))
        }
        Activation::Stdin => AutoStop::off(),
    }
}

/// The part of [`Resolved`] the daemon keeps re-reading while it runs.
///
/// Resolving once at startup made a restart the price of every settings
/// change, for every writer there is (`myna.config`, a Settings page, another
/// snap - T54). The precedence does not move: a change re-runs
/// [`Resolved::new`] with the same flags, so a `--language`
/// on the command line still outranks a settings write made an hour later, and
/// only the answer lands in these cells.
///
/// The two settings-backed knobs, and the two whose readers ask for them
/// again anyway - preedit at each transcript event, language at each press.
///
/// `hud_style` is a third kind: not resolved against anything and never read
/// by this daemon, only *carried* to the HUD over the bus. It lives here
/// because this is where the one settings subscription is, and one
/// subscription is the point - see [`myna_desktop::dbus::hud_style`] for the
/// bug that a second, independently-backed settings reader caused.
#[derive(Clone)]
pub(super) struct LiveSettings {
    pub(super) preedit: Live<bool>,
    mode: Arc<std::sync::Mutex<ModeInputs>>,
    pub(super) language: Live<Option<String>>,
    /// Raw as settings hand it over; read per press like `language`, and
    /// normalized there (not here) before it reaches a `SessionConfig`.
    pub(super) vocabulary: Live<Vec<String>>,
    /// Read at every stats tick of a running session, so a changed timeout
    /// applies to the session in progress.
    pub(super) auto_stop: Live<AutoStop>,
    pub(super) sounds: Live<bool>,
    /// Seconds the record keeps a dictation, none while it is off; read as
    /// each ends.
    pub(super) history: Live<Option<u64>>,
    /// Shared with the [`Player`], which reads it at every cue.
    sound_set: Live<SoundSet>,
    /// Open while the start cue can be heard, so the model never is.
    pub(super) quiet: Quiet,
    hud_style: Arc<tokio::sync::watch::Sender<String>>,
    /// Read at each press, and published as `ActiveChain`.
    pub(super) graph: Arc<tokio::sync::watch::Sender<Option<myna_graphs::graphs::Graph>>>,
    /// Every saved graph, for a press a setup's own keys started.
    processing: Arc<std::sync::Mutex<myna_graphs::graphs::Graphs>>,
    /// The setup the latest poke named.
    requested: myna_desktop::shortcut::control::Requested,
    /// The file being transcribed, which names its own setup.
    files: Arc<myna_desktop::files::FileJobs>,
    /// The captions graphs switched on, as the caption runner follows them.
    pub(super) captions: Arc<tokio::sync::watch::Sender<Vec<myna_graphs::graphs::Graph>>>,
    /// Where what the captions hear is saved; read as the audio flows.
    pub(super) captions_audio: Live<Option<std::path::PathBuf>>,
    /// How much of the past the captions keep.
    captions_scrollback: Live<usize>,
    /// Myna's model: what a graph naming none runs on, read per session.
    pub(super) speech_model: Live<Option<String>>,
    /// The caption overlay's look, published to the shell that draws it.
    captions_look: Arc<tokio::sync::watch::Sender<myna_settings::captions_look::Look>>,
}

impl LiveSettings {
    pub(super) fn new(resolved: &Resolved, sound_set: Live<SoundSet>) -> Self {
        Self {
            preedit: Live::new(resolved.preedit),
            mode: Arc::new(std::sync::Mutex::new(resolved.mode)),
            language: Live::new(resolved.language.clone()),
            vocabulary: Live::new(resolved.vocabulary.clone()),
            auto_stop: Live::new(resolved.auto_stop),
            sounds: Live::new(resolved.sounds),
            history: Live::new(resolved.history),
            sound_set,
            quiet: Quiet::default(),
            // The schema default until the first read in `follow`; a machine
            // with no schema installed keeps it, which is the same answer
            // `Settings::load` gives there.
            hud_style: Arc::new(tokio::sync::watch::Sender::new(
                myna_settings::settings::DEFAULT_HUD_STYLE.to_string(),
            )),
            graph: Arc::new(tokio::sync::watch::Sender::new(resolved.graph.clone())),
            processing: Arc::new(std::sync::Mutex::new(resolved.processing.clone())),
            requested: myna_desktop::shortcut::control::Requested::default(),
            files: Arc::default(),
            captions: Arc::new(tokio::sync::watch::Sender::new(resolved.captions.clone())),
            captions_audio: Live::new(resolved.captions_audio.clone()),
            captions_scrollback: Live::new(resolved.captions_scrollback),
            speech_model: Live::new(resolved.speech_model.clone()),
            captions_look: Arc::new(tokio::sync::watch::Sender::new(
                myna_settings::captions_look::Look::default(),
            )),
        }
    }

    pub(super) fn with_quiet(mut self, quiet: Quiet) -> Self {
        self.quiet = quiet;
        self
    }

    /// Keep the captions' past as `scrollback` says, which this changes.
    pub(super) fn with_scrollback(mut self, scrollback: Live<usize>) -> Self {
        self.captions_scrollback = scrollback;
        self
    }

    pub(super) fn with_files(mut self, files: Arc<myna_desktop::files::FileJobs>) -> Self {
        self.files = files;
        self
    }

    pub(super) fn with_requested(
        mut self,
        requested: myna_desktop::shortcut::control::Requested,
    ) -> Self {
        self.requested = requested;
        self
    }

    /// The graph this press runs: the setup whose own keys started it, else
    /// the one in use. Read as the session starts.
    pub(super) fn press_graph(&self) -> Option<myna_graphs::graphs::Graph> {
        let requested = self.requested.get();
        let processing = self
            .processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        processing.for_press(requested.as_deref()).cloned()
    }

    /// The model snap `graph` runs on: its own, else Myna's, else none (the
    /// only one connected). Read per session, so a change applies at the next.
    pub(super) fn model_for(&self, graph: Option<&myna_graphs::graphs::Graph>) -> Option<String> {
        myna_graphs::graphs::model_provider(
            graph.and_then(|g| g.model.provider.clone()),
            self.speech_model.get(),
        )
    }

    /// The graph the file job under way runs: the setup it names, whatever
    /// its kind.
    pub(super) fn file_graph(&self) -> Option<myna_graphs::graphs::Graph> {
        let setup = self.files.setup()?;
        let processing = self
            .processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        processing.graph(&setup).cloned()
    }

    /// Subscribe to the settings store, writing every change through these
    /// cells. The returned watch must outlive the controller - dropping it
    /// ends the subscription.
    pub(super) fn follow(
        &self,
        args: &Args,
        bus: Option<SharedBus>,
    ) -> Option<myna_settings::SettingsWatch> {
        let watch = myna_settings::settings::watch({
            let (args, live) = (args.clone(), self.clone());
            move |settings| live.settings_changed(&args, &settings)
        });
        if watch.is_some() {
            // The value this daemon started from was read before the
            // subscription existed. Re-read once now that it does, so a change
            // made in that window is applied instead of waiting for the next
            // one - a daemon started at login races anything the session
            // autostarts alongside it.
            self.settings_changed(args, &myna_settings::Settings::load());
        } else {
            // Not a failure: the same missing schema that makes `Settings::load`
            // read defaults. Said out loud because "my change did nothing" is
            // otherwise indistinguishable from a bug in the watch.
            myna_core::info_log!(
                "settings",
                "no {} schema installed - settings are startup-only",
                myna_settings::settings::SCHEMA_ID
            );
        }
        // Started after the initial read above, so the HUD is told the real
        // style once rather than the default and then a correction.
        if let Some(bus) = bus {
            tokio::spawn(myna_desktop::dbus::hud_style::run(
                Arc::clone(&bus),
                self.hud_style.subscribe(),
            ));
            tokio::spawn(myna_desktop::dbus::captions_view::run(
                bus,
                self.captions_look.subscribe(),
            ));
        }
        watch
    }

    pub(super) fn settings_changed(&self, args: &Args, settings: &myna_settings::Settings) {
        let mut mode = self
            .mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Resolved::new(args, settings, mode.backend_streams);
        *mode = now.mode;
        self.apply(&now, &preedit_reason(args.preedit, now.mode.effective()));
        self.carry_hud_style(settings);
        self.captions_look.send_if_modified(|look| {
            let changed = *look != settings.captions_look;
            look.clone_from(&settings.captions_look);
            changed
        });
    }

    /// What a press's capabilities query said about the backend now serving.
    /// Asked per press because a backend swap or an engine setting can change
    /// the answer behind the same socket.
    pub(super) fn backend_learned(&self, forced: Option<bool>, backend_streams: Option<bool>) {
        let mut mode = self
            .mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if mode.backend_streams == backend_streams {
            return;
        }
        myna_core::info_log!(
            "settings",
            "backend streams -> {}",
            backend_streams.map_or("unknown".into(), |s| s.to_string())
        );
        mode.backend_streams = backend_streams;
        let effective = mode.effective();
        self.apply_preedit(
            resolve_preedit(forced, effective.mode),
            &preedit_reason(forced, effective),
        );
    }

    /// Hand the `hud-style` nick to the forwarder. Unresolved and unvalidated
    /// on purpose: the schema constrains it on the way in and the renderer
    /// falls back on anything it does not know, so a daemon that "corrected" a
    /// newer nick would be the thing stopping a newer HUD from honouring it.
    fn carry_hud_style(&self, settings: &myna_settings::Settings) {
        let nick = settings
            .hud_style
            .clone()
            .unwrap_or_else(|| myna_settings::settings::DEFAULT_HUD_STYLE.to_string());
        if *self.hud_style.borrow() == nick {
            return;
        }
        myna_core::info_log!("settings", "hud-style -> {nick} (live, pushed to the HUD)");
        self.hud_style.send_replace(nick);
    }

    /// Write the new resolution through, logging only what actually moved -
    /// `GSettings` notifies per key, so most changes touch neither of these.
    ///
    /// A change that resolves to the value already in force is the interesting
    /// *silent* case (a flag outranks it), so it is logged too - at the debug
    /// tier, where it explains "I changed it and nothing happened" without
    /// filling a long-lived daemon's journal.
    pub(super) fn apply(&self, resolved: &Resolved, reason: &str) {
        self.apply_preedit(resolved.preedit, reason);
        if self.language.get() != resolved.language {
            myna_core::info_log!(
                "settings",
                "language -> {} (live, from the next press)",
                resolved.language.as_deref().unwrap_or("(backend default)")
            );
            self.language.set(resolved.language.clone());
        }
        if self.vocabulary.get() != resolved.vocabulary {
            myna_core::info_log!(
                "settings",
                "vocabulary -> {} word(s) (live, from the next press)",
                resolved.vocabulary.len()
            );
            self.vocabulary.set(resolved.vocabulary.clone());
        }
        if self.auto_stop.get() != resolved.auto_stop {
            myna_core::info_log!(
                "settings",
                "silence timeout -> {:?} (live, applies to a running session)",
                resolved.auto_stop.silence
            );
            self.auto_stop.set(resolved.auto_stop);
        }
        if self.captions_audio.get() != resolved.captions_audio {
            let on = resolved.captions_audio.is_some();
            myna_core::info_log!("settings", "saving captions audio -> {on} (live)");
            self.captions_audio.set(resolved.captions_audio.clone());
        }
        self.captions_scrollback.set(resolved.captions_scrollback);
        if self.speech_model.get() != resolved.speech_model {
            myna_core::info_log!(
                "settings",
                "speech model -> {} (live, from the next session)",
                resolved
                    .speech_model
                    .as_deref()
                    .unwrap_or("(the only one connected)")
            );
            self.speech_model.set(resolved.speech_model.clone());
        }
        *self
            .processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = resolved.processing.clone();
        self.captions.send_if_modified(|on| {
            let changed = *on != resolved.captions;
            if changed {
                myna_core::info_log!(
                    "settings",
                    "captions graphs on: {}",
                    resolved.captions.len()
                );
                on.clone_from(&resolved.captions);
            }
            changed
        });
        if *self.graph.borrow() != resolved.graph {
            myna_core::info_log!(
                "settings",
                "graph -> {} (live, from the next press)",
                resolved.graph.as_ref().map_or("none", |c| c.name.as_str())
            );
            self.graph.send_replace(resolved.graph.clone());
        }
        if self.sounds.get() != resolved.sounds {
            myna_core::info_log!("settings", "sounds -> {} (live)", resolved.sounds);
            self.sounds.set(resolved.sounds);
        }
        if self.history.get() != resolved.history {
            myna_core::info_log!("settings", "processing history -> {:?}", resolved.history);
            self.history.set(resolved.history);
        }
        if self.sound_set.get() != resolved.sound_set {
            myna_core::info_log!(
                "settings",
                "sound set -> {} (live)",
                resolved.sound_set.nick()
            );
            self.sound_set.set(resolved.sound_set);
        }
    }

    fn apply_preedit(&self, preedit: bool, reason: &str) {
        if self.preedit.get() == preedit {
            myna_core::dbg_log!("settings", "preedit stays {preedit} ({reason})");
        } else {
            myna_core::info_log!("settings", "preedit -> {preedit} ({reason})");
            self.preedit.set(preedit);
        }
    }
}

/// The injector still has the final say downstream: the controller renders a
/// preedit only where the backend has a real preedit region
/// (`Injector::capabilities`).
pub(super) fn resolve_preedit(forced: Option<bool>, mode: myna_core::StreamingMode) -> bool {
    forced.unwrap_or(mode == myna_core::StreamingMode::Streaming)
}

/// Why preedit came out the way it did, for the journal.
///
/// It is the one setting nobody typed, so "why are partials not showing" has
/// to be answerable from the log alone: a flag forced it, the user's choice
/// decided it, or the backend's own mode did. Kept separate from
/// [`resolve_preedit`] so that resolving - which now happens again on every
/// settings change - stays silent, and only the startup line and an actual
/// change say anything.
pub(super) fn preedit_reason(forced: Option<bool>, mode: myna_core::EffectiveMode) -> String {
    match forced {
        Some(forced) => format!("forced {forced} by flag"),
        None => format!("from {mode}"),
    }
}

/// The backend's `Capabilities.streaming`, `None` when it does not say or
/// cannot be asked.
pub(super) async fn backend_streams(socket: &std::path::Path) -> Option<bool> {
    match myna_orchestrator::query_capabilities(socket).await {
        Ok(caps) => caps.streaming,
        Err(e) => {
            myna_core::dbg_log!("settings", "capabilities query failed: {e}");
            None
        }
    }
}
