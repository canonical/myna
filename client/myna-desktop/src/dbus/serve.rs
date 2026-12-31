//! The real `zbus`-backed [`Bus`]: serves `com.canonical.Myna.Dictation` at
//! `/com/canonical/Myna/Dictation` on the session bus (feature 004, contract
//! dbus-interface.md §Bus topology). State, level and the HUD's presentation
//! style, and the processing graph's: `DraftText` and `DraftTail` carry
//! dictated text, but only while a graph holds it back from the field, for
//! the desktop component that shows it.
//!
//! Name lifecycle: requested at [`ZbusBus::serve`], released when the
//! connection drops at shutdown (P13/P14; the gated round-trip suite proves
//! it). `Toggle` pokes the daemon's [`ControlTrigger`], which is what the
//! desktop custom shortcut calls. `PreviewSounds` plays a sound set through the
//! daemon's own [`Previewer`], for Myna Settings' Preview button: the cues are
//! compiled into the daemon, so the daemon is the one that can play them.
//!
//! [`ControlTrigger`]: crate::shortcut::control::ControlTrigger
//! [`Previewer`]: crate::sound::player::Previewer
//!
//! The name doubles as the daemon's **singleton lock**: exactly one
//! `myna-desktop` may own it, and failing to get it is fatal rather than a
//! degrade (see [`ServeError::AlreadyRunning`]).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use zbus::Connection;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::BusName;

use crate::dbus::clipboard::Broker;
use crate::dbus::{BUS_NAME, Bus, OBJECT_PATH, PropertyValue};
use crate::indicator::dbus::wire_state;
use crate::sound::player::Previewer;

/// Why [`ZbusBus::serve`] failed. The two arms have opposite dispositions:
/// [`Self::Bus`] degrades to notifications, [`Self::AlreadyRunning`] must not.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// Another `myna-desktop` owns the name. A second daemon can never be a
    /// working daemon: the shortcut reaches whoever owns the name, so the
    /// second one would never hear a press.
    #[error("another myna-desktop already owns {BUS_NAME}")]
    AlreadyRunning {
        /// PID of the owner, when the bus will tell us.
        owner_pid: Option<u32>,
    },
    /// The session bus is unreachable or unusable - fall back to
    /// notifications (P15).
    #[error(transparent)]
    Bus(#[from] zbus::Error),
}

/// The served property values (the `com.canonical.Myna.Dictation` members — the
/// interface defines no signals; every update is pushed via the standard
/// `PropertiesChanged`, the one broadcast that crosses snap confinement to
/// unconfined subscribers, contract §Confinement). `State` starts `idle`,
/// levels at floor, no error — the dormant snapshot a name-appeared client
/// reads (X8).
#[derive(Debug, Default)]
struct ServedState {
    state: String,
    audio_rms: f64,
    audio_peak: f64,
    status_message: String,
    hud_style: String,
    /// Always `control`, for Myna Settings releases that still ask.
    activation: String,
    audio_dropped_not_active: u64,
    /// The last session's input levels; NaN until a session has ended.
    input_offset: f64,
    input_noise_floor: f64,
    input_speech_level: f64,
    input_snr: f64,
    /// The latest failure's headline, empty until one happens. Sticky: see
    /// [`crate::dbus::publish_last_error`].
    last_error: String,
    last_error_detail: String,
    /// When it happened, in microseconds since the epoch; 0 for never.
    last_error_time: i64,
    /// How the model served the last session that reached it.
    backend_warning: String,

    /// Held text, and the recogniser's guess after it; empty when none.
    draft_text: String,
    draft_tail: String,
    /// The id of the graph in use, empty for none.
    active_chain: String,
    /// The connected providers' models, as JSON capabilities.
    text_models: String,
    /// The installed voices, as JSON.
    voices: String,
    /// The engines each connected speech model offers, as JSON; empty when
    /// none offers a choice.
    model_engines: String,
    /// What each connected speech model says it does, as JSON; empty until
    /// the first scan.
    features: String,
    /// The id of the latest clipboard request, for the component that owns
    /// the clipboard to fetch; never the text.
    clipboard_request: String,
    /// How the latest file transcription ended, as JSON; empty for none.
    file_result: String,
    /// What the daemon is doing, as JSON; empty for nothing.
    activity: String,
    /// What a screen reader is to be told next, as JSON.
    announcement: String,
    /// The live captions, as JSON; empty for none.
    captions: String,
    /// Every setup's caption, as JSON, for Settings; empty for none.
    caption_status: String,
    /// How they look, as JSON (`myna_settings::captions_look::Look::to_wire`).
    captions_look: String,
    /// Where the shortcut stands, as JSON; empty without the portal path.
    setup: String,
    /// How the daemon is packaged, as JSON (`myna_core::packaging`).
    packaging: String,
}

impl ServedState {
    fn new() -> Self {
        Self {
            state: wire_state::IDLE.to_string(),
            // Read here, not left empty for the forwarder to fill: a HUD that
            // connects between `serve()` and the first publish reads this
            // snapshot, and a blank would make it render the wrong meter for
            // that window. The daemon is the only settings reader (see
            // `dbus::hud_style`), so this read is also the only one.
            hud_style: myna_settings::Settings::load()
                .hud_style
                .unwrap_or_else(|| myna_settings::settings::DEFAULT_HUD_STYLE.to_string()),
            packaging: crate::adapters::current().to_wire(),
            input_offset: f64::NAN,
            input_noise_floor: f64::NAN,
            input_speech_level: f64::NAN,
            input_snr: f64::NAN,
            ..Default::default()
        }
    }
}

/// Tracks which HUD clients are currently registered via
/// `RegisterClient`/`UnregisterClient`. The sender's unique bus name
/// (`:1.xxx`) is the key, so a client that dies without unregistering can be
/// pruned when its name vanishes.
#[derive(Debug, Default)]
pub struct ClientRegistry {
    clients: Mutex<HashSet<String>>,
    has_clients: AtomicBool,
}

impl ClientRegistry {
    pub(crate) fn insert(&self, sender: String) -> u32 {
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        clients.insert(sender);
        let count = u32::try_from(clients.len()).unwrap_or(u32::MAX);
        self.has_clients
            .store(!clients.is_empty(), Ordering::SeqCst);
        count
    }

    pub(crate) fn remove(&self, sender: &str) -> u32 {
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        clients.remove(sender);
        let count = u32::try_from(clients.len()).unwrap_or(u32::MAX);
        self.has_clients
            .store(!clients.is_empty(), Ordering::SeqCst);
        count
    }

    pub(crate) fn remove_if_present(&self, sender: &str) -> bool {
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = clients.remove(sender);
        if removed {
            self.has_clients
                .store(!clients.is_empty(), Ordering::SeqCst);
        }
        removed
    }

    /// Whether at least one client is currently registered.
    pub fn has_clients(&self) -> bool {
        self.has_clients.load(Ordering::SeqCst)
    }

    /// Number of registered clients.
    fn len(&self) -> usize {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

/// The `com.canonical.Myna.Dictation` object. Properties read the shared [`ServedState`]
/// (updated by the publisher through the [`Bus`] seam); `Toggle` pokes the
/// trigger when one is attached, and is otherwise a no-op.
struct DictationObject {
    served: Arc<Mutex<ServedState>>,
    trigger: Option<crate::shortcut::control::Poke>,
    binding: Option<crate::shortcut::portal::Binding>,
    preview: Option<Previewer>,
    clients: Arc<ClientRegistry>,
    rescan: Option<Arc<tokio::sync::Notify>>,
    engine_scans: Arc<tokio::sync::Notify>,
    clipboard: Option<Arc<Broker>>,
    files: Option<Arc<crate::files::FileJobs>>,
    activity: Option<Arc<crate::activity::Tracker>>,
    captions: Option<crate::captions::Board>,
}

/// Why `PreviewSounds` played nothing, as
/// `com.canonical.Myna.Dictation.Error.<variant>` on the wire so Myna Settings
/// can tell the user which.
/// A caller's string as an error or the log may repeat it: the start of it,
/// so a client cannot make the daemon echo megabytes.
fn shown(text: &str) -> &str {
    const MAX: usize = 64;
    text.char_indices()
        .nth(MAX)
        .map_or(text, |(end, _)| text.get(..end).unwrap_or(text))
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "com.canonical.Myna.Dictation.Error")]
pub enum PreviewError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// A session is under way: the microphone would record the preview.
    Busy(String),
    /// A preview is already playing; a second would replay over its end.
    AlreadyPlaying(String),
    /// Not a `sound-set` nick this daemon knows.
    UnknownSoundSet(String),
    /// This daemon runs without a sound player.
    NoPlayer(String),
}

/// `PreviewSounds`, off the bus. Only between sessions: from the press until
/// the session is over the microphone may be open, and a preview played then
/// would be dictated.
fn preview_sounds(
    state: &str,
    nick: &str,
    preview: Option<&Previewer>,
) -> Result<(), PreviewError> {
    let set = myna_settings::SoundSet::from_nick(nick)
        .ok_or_else(|| PreviewError::UnknownSoundSet(format!("no sound set {:?}", shown(nick))))?;
    if ![wire_state::IDLE, wire_state::NOTICE, wire_state::ERROR].contains(&state) {
        return Err(PreviewError::Busy(format!("dictation is {state}")));
    }
    let preview =
        preview.ok_or_else(|| PreviewError::NoPlayer("no sound player is running".into()))?;
    preview
        .preview(set)
        .ok()
        .ok_or_else(|| PreviewError::AlreadyPlaying("a preview is already playing".into()))
}

#[zbus::interface(name = "com.canonical.Myna.Dictation")]
impl DictationObject {
    /// `Toggle`: start dictation if idle, else stop it.
    fn toggle(&self) {
        // A dictation still being processed cannot be followed by another:
        // say what runs, and how to end it.
        if self.activity.as_ref().is_some_and(|a| a.busy()) {
            return;
        }
        if let Some(trigger) = &self.trigger {
            trigger.poke();
        }
    }

    /// `SkipStep`: stop waiting for the step in progress; its text goes on
    /// as it was. False when no step is running.
    fn skip_step(&self) -> bool {
        self.activity.as_ref().is_some_and(|a| a.skip())
    }

    /// `Escape`: the user pressed it while Myna held it for a dictation
    /// being processed. One press skips the step that runs, a second within
    /// a short window cancels the dictation. The surface that grabbed the
    /// key only reports presses; what they mean is decided here, once.
    fn escape(&self) {
        if let Some(activity) = &self.activity {
            let meant = activity.escape();
            myna_core::dbg_log!("dbus", "Escape -> {meant:?}");
        }
    }

    /// `RequestShortcut`: ask the portal to bind the dictation shortcut. This
    /// is the explicit setup action from Myna Settings; it opens the desktop
    /// confirmation dialog without starting a dictation.
    fn request_shortcut(&self) {
        if let Some(binding) = &self.binding {
            binding.request();
        }
    }

    /// `ToggleSetup`: `Toggle`, running the dictation setup `id` instead of
    /// the one in use when it starts a session. A setup's own keys call it.
    fn toggle_setup(&self, id: &str) {
        if let Some(trigger) = &self.trigger {
            trigger.poke_setup(Some(id.to_owned()));
        }
    }

    /// `TranscribeFile`: run the PCM on pipe `pcm` (16 kHz mono S16LE, ended
    /// by closing it) through setup `setup` as its own job, never a dictation
    /// (no pill, no cues, no press), that saves its
    /// text to `name`, a file granted to the daemon; `FileResult` follows. Refused
    /// while a dictation or another file is under way.
    fn transcribe_file(
        &self,
        setup: &str,
        name: &str,
        pcm: zbus::OwnedFd,
    ) -> zbus::fdo::Result<()> {
        use zbus::fdo::Error;
        let Some(files) = &self.files else {
            return Err(Error::NotSupported(
                "this daemon cannot transcribe files".into(),
            ));
        };
        let name = std::path::Path::new(name)
            .is_absolute()
            .then_some(name)
            .filter(|n| std::path::Path::new(n).file_name().is_some())
            .ok_or_else(|| Error::InvalidArgs(format!("not a granted file: {:?}", shown(name))))?;
        let state = self
            .served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .clone();
        let idle = [wire_state::IDLE, wire_state::NOTICE, wire_state::ERROR];
        if !idle.contains(&state.as_str()) {
            return Err(Error::Failed(format!("busy: dictation is {state}")));
        }
        let job = crate::files::FileJob {
            setup: setup.to_owned(),
            name: name.to_owned(),
            pcm: std::os::fd::OwnedFd::from(pcm),
        };
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .file_result
            .clear();
        if !files.submit(job) {
            return Err(Error::Failed(
                "busy: another file is being transcribed".into(),
            ));
        }
        Ok(())
    }

    /// `StopFile`: end the running `TranscribeFile` job now with the text
    /// recognised so far, dropping the audio not yet recognised. False when
    /// no file is being transcribed.
    fn stop_file(&self) -> bool {
        self.files.as_ref().is_some_and(|files| files.stop())
    }

    /// Refresh `ModelEngines` and `Features` on demand. Requests coalesce
    /// while a scan runs; no client registration or idle polling is needed.
    fn scan_model_engines(&self) {
        self.engine_scans.notify_one();
    }

    /// `ScanTextModels`: ask the text providers again what they serve, as a
    /// press does; `TextModels` follows once they have answered, if it
    /// changed. Myna Settings calls it so a provider installed or refreshed
    /// since shows without a dictation.
    fn scan_text_models(&self) {
        if let Some(rescan) = &self.rescan {
            rescan.notify_one();
        }
    }

    /// `PreviewSounds`: play the start, stop and error cues of the set named
    /// by its `sound-set` nick, whatever the setting holds. Returns once the
    /// preview is queued, not when it has played.
    fn preview_sounds(&self, set: &str) -> Result<(), PreviewError> {
        let state = self
            .served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .clone();
        let result = preview_sounds(&state, set, self.preview.as_ref());
        myna_core::info_log!("dbus", "PreviewSounds {} -> {result:?}", shown(set));
        result
    }

    /// `TakeClipboard`: the text of clipboard request `id`, for the one
    /// component that owns the clipboard. Only the first caller gets it.
    fn take_clipboard(&self, id: &str) -> zbus::fdo::Result<String> {
        self.clipboard
            .as_ref()
            .and_then(|broker| broker.take(id))
            .ok_or_else(|| {
                zbus::fdo::Error::InvalidArgs(format!("no clipboard request {:?}", shown(id)))
            })
    }

    /// `CaptionsPast`: what the captions setup `id` said before the words it
    /// shows, a page at a time, as JSON (`{"said": [{speaker?, text}],
    /// "before": n}`, oldest first). `before` is the caption's own `past`
    /// for the newest page, then what each page says, until that is 0.
    fn captions_past(&self, id: &str, before: u64) -> String {
        self.captions
            .as_ref()
            .map(|board| board.past_json(id, before))
            .unwrap_or_default()
    }

    /// `TurnOffCaptions`: switch the captions setup `id` off, the switch
    /// Settings shows, from the caption window, which cannot write the
    /// store. The other setups stay on; the daemon stops this one once it
    /// has read the change back.
    #[expect(
        clippy::unused_self,
        reason = "zbus interface method; the store is the state"
    )]
    fn turn_off_captions(&self, id: &str) -> zbus::fdo::Result<()> {
        let store = myna_settings::settings::Store::open()
            .ok_or_else(|| zbus::fdo::Error::Failed("no settings schema".into()))?;
        myna_settings::graphs::turn_off_captions_in(store.gio(), id)
            .map_err(zbus::fdo::Error::Failed)
    }

    /// `ClipboardOwned`: whether the desktop now holds request `id`'s text.
    fn clipboard_owned(&self, id: &str, ok: bool) {
        if let Some(broker) = &self.clipboard {
            broker.owned(id, ok);
        }
    }

    /// `RegisterClient`: a HUD client announces itself. The sender's unique
    /// bus name is the identity; the call is idempotent and the server
    /// monitors `NameOwnerChanged` so a crashed client is pruned without an
    /// explicit `UnregisterClient`. Returns the current client count.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus #[zbus(header)] parameter is passed by value"
    )]
    fn register_client(&self, #[zbus(header)] header: Header<'_>) -> u32 {
        let sender = header.sender().map(ToString::to_string).unwrap_or_default();
        if sender.is_empty() {
            return u32::try_from(self.clients.len()).unwrap_or(u32::MAX);
        }
        let count = self.clients.insert(sender.clone());
        myna_core::info_log!("dbus", "RegisterClient {sender} -> {count} client(s)");
        count
    }

    /// `UnregisterClient`: the HUD is going away. Idempotent.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus #[zbus(header)] parameter is passed by value"
    )]
    fn unregister_client(&self, #[zbus(header)] header: Header<'_>) -> u32 {
        let sender = header.sender().map(ToString::to_string).unwrap_or_default();
        if sender.is_empty() {
            return u32::try_from(self.clients.len()).unwrap_or(u32::MAX);
        }
        let count = self.clients.remove(&sender);
        myna_core::info_log!("dbus", "UnregisterClient {sender} -> {count} client(s)");
        count
    }

    #[zbus(property)]
    fn state(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .clone()
    }

    #[zbus(property)]
    fn audio_rms(&self) -> f64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .audio_rms
    }

    #[zbus(property)]
    fn audio_peak(&self) -> f64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .audio_peak
    }

    /// Chunks refused because the session was already over. Only ever a bug.
    #[zbus(property)]
    fn audio_dropped_not_active(&self) -> u64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .audio_dropped_not_active
    }

    /// `InputOffset`: the last session's median chunk mean, signed linear full
    /// scale (its DC offset); NaN until a session has ended.
    #[zbus(property)]
    fn input_offset(&self) -> f64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .input_offset
    }

    /// `InputNoiseFloor`: the quietest the last session's input got.
    #[zbus(property)]
    fn input_noise_floor(&self) -> f64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .input_noise_floor
    }

    /// `InputSpeechLevel`: the loudest sustained voice in the last session,
    /// 0 when none was heard.
    #[zbus(property)]
    fn input_speech_level(&self) -> f64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .input_speech_level
    }

    /// `InputSnr`: the last session's speech-band signal-to-noise ratio in
    /// dB; NaN until a session has ended, or when it had too little sound.
    #[zbus(property)]
    fn input_snr(&self) -> f64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .input_snr
    }

    #[zbus(property)]
    fn status_message(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status_message
            .clone()
    }

    /// `Activation`: how the key reaches the daemon, always `control` now.
    #[zbus(property)]
    fn activation(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .activation
            .clone()
    }

    /// `LastError`: the latest failure's headline, as `StatusMessage` showed
    /// it; empty until one happens, and never cleared.
    #[zbus(property)]
    fn last_error(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_error
            .clone()
    }

    /// `LastErrorDetail`: the untranslated cause behind `LastError`. May name
    /// paths; consumers redact before showing or exporting it.
    #[zbus(property)]
    fn last_error_detail(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_error_detail
            .clone()
    }

    /// `LastErrorTime`: when `LastError` was set, in microseconds since the
    /// epoch; 0 for never.
    #[zbus(property)]
    fn last_error_time(&self) -> i64 {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_error_time
    }

    /// `BackendWarning`: the headline of the warning the model gave in the
    /// last session that reached it, empty when it served as configured or
    /// before any session has.
    #[zbus(property)]
    fn backend_warning(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .backend_warning
            .clone()
    }

    /// `HudStyle`: which audio-level presentation the HUD should draw, as the
    /// `hud-style` settings nick. The renderer reads no settings of its own -
    /// see `dbus::hud_style` for why that reader was removed rather than
    /// repaired.
    #[zbus(property)]
    fn hud_style(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hud_style
            .clone()
    }

    #[zbus(property)]
    fn draft_text(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .draft_text
            .clone()
    }

    #[zbus(property)]
    fn draft_tail(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .draft_tail
            .clone()
    }

    /// `TextModels`: what the connected text providers serve as of the last
    /// press, models not installed included: the JSON list of
    /// `myna_graphs::text_wire::Served`, one per provider.
    #[zbus(property)]
    fn text_models(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .text_models
            .clone()
    }

    /// `Voices`: the installed voices of the connected voice providers as
    /// of the last press: the JSON list of `myna_core::voice_wire::Voice`.
    #[zbus(property)]
    fn voices(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .voices
            .clone()
    }

    /// `ModelEngines`: the connected speech models that offer a choice of
    /// engine, as a JSON list of `myna_graphs::engines::ModelEngines` with what
    /// each costs in memory and what is free. A model with one engine, or no
    /// answer, is not listed.
    #[zbus(property)]
    fn model_engines(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .model_engines
            .clone()
    }

    /// `Features`: what every connected speech model says it does (word
    /// timings, vocabulary, the build that serves) and whether a speaker
    /// identification provider is connected, as the JSON of
    /// `myna_graphs::features::Features`. Diagnostics names a model that lacks
    /// what a setup needs from it.
    #[zbus(property)]
    fn features(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .features
            .clone()
    }

    /// `ClipboardRequest`: the id of the latest request to put text on the
    /// clipboard. The text is fetched with `TakeClipboard`, never broadcast.
    #[zbus(property)]
    fn clipboard_request(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clipboard_request
            .clone()
    }

    /// `FileResult`: how the latest file ended, as JSON `{name, ok, message}`.
    #[zbus(property)]
    fn file_result(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .file_result
            .clone()
    }

    /// `Captions`: what each switched-on captions graph with Captions on screen hears, as JSON
    /// (`{"captions": [{id, name, source, stream, status, message, text, stable}]}`); empty
    /// until one runs. A caption window follows it.
    #[zbus(property)]
    fn captions(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .captions
            .clone()
    }

    /// `CaptionStatus`: how every switched-on captions graph is doing, as
    /// `Captions` but including the setups that have no Captions on screen, for
    /// Settings. The overlays follow `Captions`, which has only the others.
    #[zbus(property)]
    fn caption_status(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .caption_status
            .clone()
    }

    /// `CaptionsLook`: the font, background opacity and tint the user chose
    /// for the captions, as JSON (`{}` while none is set), from the
    /// `captions-font`, `captions-opacity` and `captions-tint` settings.
    #[zbus(property)]
    fn captions_look(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .captions_look
            .clone()
    }

    /// `Setup`: where the portal's shortcut stands, as JSON (`shortcut`:
    /// `unbound`, `pending`, `bound`, `declined` or `unavailable`; `trigger`:
    /// the desktop's description of the key it bound, or null; `autostart`:
    /// `unavailable`, present only when the desktop's portal has no
    /// Background backend to start the app at login); Settings shows its
    /// setup row and its autostart warning from it. Dictation is not gated
    /// on it.
    #[zbus(property)]
    fn setup(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .setup
            .clone()
    }

    /// `Activity`: what the daemon is doing, as JSON
    /// (`myna_core::activity::Activity`); empty when nothing is. A reader
    /// counts the elapsed time on its own clock.
    #[zbus(property)]
    fn activity(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .activity
            .clone()
    }

    /// `Packaging`: how the daemon is packaged, as JSON
    /// (`myna_core::packaging::Packaging`). Fixed for the daemon's life.
    #[zbus(property)]
    fn packaging(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .packaging
            .clone()
    }

    /// `Announcement`: what a screen reader is to be told, as JSON
    /// (`myna_core::activity::Announcement`); a new `seq` is a new one.
    #[zbus(property)]
    fn announcement(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .announcement
            .clone()
    }

    /// `ActiveChain`: the id of the graph in use, empty for none. Setting it
    /// writes the settings store, which stays the source of truth: the value
    /// follows once the daemon has read the change back.
    #[zbus(property)]
    fn active_chain(&self) -> String {
        self.served
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_chain
            .clone()
    }

    #[zbus(property)]
    #[expect(
        clippy::unused_self,
        reason = "zbus interface property setter requires &self"
    )]
    fn set_active_chain(&self, id: String) -> zbus::fdo::Result<()> {
        let store = myna_settings::settings::Store::open()
            .ok_or_else(|| zbus::fdo::Error::Failed("no settings schema".into()))?;
        let id = Some(id).filter(|id| !id.is_empty());
        myna_settings::graphs::activate_in(store.gio(), id.as_deref())
            .map_err(zbus::fdo::Error::InvalidArgs)
    }
}

/// The real session-bus [`Bus`]. Best-effort: a bus hiccup is logged, never
/// fatal — dictation must not die because the indicator surface did (P15).
#[derive(Debug)]
pub struct ZbusBus {
    conn: Connection,
    served: Arc<Mutex<ServedState>>,
    clients: Arc<ClientRegistry>,
    engine_scans: Arc<tokio::sync::Notify>,
    /// Flips to `true` once the connection behind `conn` is gone for good.
    lost: tokio::sync::watch::Sender<bool>,
}

impl ZbusBus {
    /// Connect to the session bus, serve `/com/canonical/Myna/Dictation`, and take the
    /// well-known name (C1). [`ServeError::Bus`] means the bus is unreachable
    /// and the caller falls back to `NotifyIndicator` (P15);
    /// [`ServeError::AlreadyRunning`] means a second daemon and is fatal.
    pub async fn serve() -> Result<Self, ServeError> {
        Self::serve_with(None, None, None, None, None, None, None, None).await
    }

    /// Like [`serve`](Self::serve), with `Toggle` poking `trigger`,
    /// `PreviewSounds` playing through `preview` and `ScanTextModels`
    /// notifying `rescan` and clipboard requests handled by `clipboard`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the session surface wires these optional daemon handles in one place"
    )]
    pub async fn serve_with(
        trigger: Option<crate::shortcut::control::Poke>,
        preview: Option<Previewer>,
        rescan: Option<Arc<tokio::sync::Notify>>,
        clipboard: Option<Arc<Broker>>,
        files: Option<Arc<crate::files::FileJobs>>,
        activity: Option<Arc<crate::activity::Tracker>>,
        captions: Option<crate::captions::Board>,
        binding: Option<crate::shortcut::portal::Binding>,
    ) -> Result<Self, ServeError> {
        let conn = connect_session().await?;
        let served = Arc::new(Mutex::new(ServedState::new()));
        let clients: Arc<ClientRegistry> = Arc::new(ClientRegistry::default());
        let engine_scans = Arc::new(tokio::sync::Notify::new());
        conn.object_server()
            .at(
                OBJECT_PATH,
                DictationObject {
                    served: Arc::clone(&served),
                    trigger,
                    binding,
                    preview,
                    clients: Arc::clone(&clients),
                    rescan,
                    engine_scans: Arc::clone(&engine_scans),
                    clipboard: clipboard.clone(),
                    files: files.clone(),
                    activity,
                    captions: captions.clone(),
                },
            )
            .await?;
        // `DoNotQueue` alone. zbus's default is all three flags, which makes
        // the name last-writer-wins in both directions: without
        // `AllowReplacement` a later daemon cannot take the indicator from
        // us, and without `ReplaceExisting` we cannot take it from an
        // earlier one - the request just reports who is already there.
        //
        // "Already there" arrives two ways: zbus turns the bus's `Exists`
        // reply into `Error::NameTaken`, and a queued request (impossible
        // under `DoNotQueue`, but the reply shape allows it) says the same.
        // Both are the singleton violation, not a bus fault.
        let reply = match conn
            .request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
            .await
        {
            Ok(reply) => reply,
            Err(zbus::Error::NameTaken) => {
                return Err(ServeError::AlreadyRunning {
                    owner_pid: name_owner_pid(&conn).await,
                });
            }
            Err(e) => return Err(ServeError::Bus(e)),
        };
        match reply {
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
                myna_core::info_log!("dbus", "acquired {BUS_NAME}");
                let bus = Self {
                    conn,
                    served,
                    clients: Arc::clone(&clients),
                    engine_scans,
                    lost: tokio::sync::watch::Sender::new(false),
                };
                bus.spawn_client_prune_task();
                if let Some(broker) = clipboard {
                    bus.spawn_clipboard_announcer(&broker);
                }
                if let Some(files) = files {
                    bus.spawn_file_announcer(&files);
                }
                if let Some(board) = captions {
                    bus.spawn_caption_announcer(&board);
                }
                Ok(bus)
            }
            RequestNameReply::Exists | RequestNameReply::InQueue => {
                Err(ServeError::AlreadyRunning {
                    owner_pid: name_owner_pid(&conn).await,
                })
            }
        }
    }

    /// Requests from Settings to refresh the connected models' engines and
    /// features. The publisher waits here instead of contacting idle models.
    pub fn engine_scans(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.engine_scans)
    }

    /// Publish each clipboard request's id as `ClipboardRequest`.
    fn spawn_clipboard_announcer(&self, broker: &Broker) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        broker.announce_on(tx);
        let conn = self.conn.clone();
        let served = Arc::clone(&self.served);
        tokio::spawn(async move {
            while let Some(id) = rx.recv().await {
                served
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clipboard_request = id;
                let Ok(iface_ref) = conn
                    .object_server()
                    .interface::<_, DictationObject>(OBJECT_PATH)
                    .await
                else {
                    continue;
                };
                let iface = iface_ref.get().await;
                if let Err(e) = iface
                    .clipboard_request_changed(iface_ref.signal_emitter())
                    .await
                {
                    myna_core::dbg_log!("dbus", "clipboard request publish failed: {e}");
                }
            }
        });
    }

    /// Publish the captions as `Captions` whenever they change. Only the
    /// latest matters, so a burst of words is one signal.
    fn spawn_caption_announcer(&self, board: &crate::captions::Board) {
        let mut rx = board.subscribe();
        let conn = self.conn.clone();
        let served = Arc::clone(&self.served);
        tokio::spawn(async move {
            loop {
                let (overlay, all) = {
                    let board = rx.borrow_and_update();
                    (
                        crate::captions::overlay_json(&board),
                        crate::captions::to_json(&board),
                    )
                };
                {
                    let mut served = served
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    served.captions = overlay;
                    served.caption_status = all;
                }
                if let Ok(iface_ref) = conn
                    .object_server()
                    .interface::<_, DictationObject>(OBJECT_PATH)
                    .await
                {
                    let iface = iface_ref.get().await;
                    if let Err(e) = iface.captions_changed(iface_ref.signal_emitter()).await {
                        myna_core::dbg_log!("dbus", "captions publish failed: {e}");
                    }
                    if let Err(e) = iface
                        .caption_status_changed(iface_ref.signal_emitter())
                        .await
                    {
                        myna_core::dbg_log!("dbus", "caption status publish failed: {e}");
                    }
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    /// Publish how each file transcription ended as `FileResult`.
    fn spawn_file_announcer(&self, files: &crate::files::FileJobs) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        files.announce_on(tx);
        let conn = self.conn.clone();
        let served = Arc::clone(&self.served);
        tokio::spawn(async move {
            while let Some(result) = rx.recv().await {
                served
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .file_result = match serde_json::to_string(&result) {
                    Ok(json) => json,
                    Err(err) => {
                        myna_core::dbg_log!("dbus", "failed to serialize FileResult: {err}");
                        String::new()
                    }
                };
                let Ok(iface_ref) = conn
                    .object_server()
                    .interface::<_, DictationObject>(OBJECT_PATH)
                    .await
                else {
                    continue;
                };
                let iface = iface_ref.get().await;
                if let Err(e) = iface.file_result_changed(iface_ref.signal_emitter()).await {
                    myna_core::dbg_log!("dbus", "file result publish failed: {e}");
                }
            }
        });
    }

    /// Watch `NameOwnerChanged` for the life of the connection: prune HUD
    /// clients that vanish, and when the stream itself ends - which zbus does
    /// only once the socket is closed - report the bus as lost.
    fn spawn_client_prune_task(&self) {
        let conn = self.conn.clone();
        let clients = Arc::clone(&self.clients);
        let lost = self.lost.clone();
        tokio::spawn(async move {
            use futures_util::StreamExt;
            let Ok(proxy) = DBusProxy::new(&conn).await else {
                return;
            };
            let Ok(mut stream) = proxy.receive_name_owner_changed().await else {
                return;
            };
            while let Some(change) = stream.next().await {
                let Ok(args) = change.args() else { continue };
                // Only care when a unique name loses its owner (client vanished without UnregisterClient).
                if args.new_owner().is_some() {
                    continue;
                }
                let vanished = args.name().as_str().to_string();
                if vanished.starts_with(':') && clients.remove_if_present(&vanished) {
                    myna_core::info_log!(
                        "dbus",
                        "pruned vanished client {vanished} -> {} client(s)",
                        clients.len()
                    );
                }
            }
            let _sent = lost.send(true);
        });
    }

    /// Resolves once the session bus behind this publisher is gone (a logout
    /// replaces it), taking the well-known name with it. There is no
    /// reconnecting to a bus: the caller exits non-zero and the service's
    /// `Restart=on-failure` brings a fresh process up on the new one.
    pub fn lost(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let mut rx = self.lost.subscribe();
        async move {
            // Err means the sender is gone, which is the bus gone too.
            drop(rx.wait_for(|lost| *lost).await);
        }
    }

    /// The shared client registry, for the dynamic notification fallback.
    pub fn client_registry(&self) -> Arc<ClientRegistry> {
        Arc::clone(&self.clients)
    }
}

/// PID of whoever currently owns [`BUS_NAME`], for the "already running"
/// message. Best-effort: the answer is advice to a human, not control flow.
async fn name_owner_pid(conn: &Connection) -> Option<u32> {
    let name = BusName::try_from(BUS_NAME).ok()?;
    DBusProxy::new(conn)
        .await
        .ok()?
        .get_connection_unix_process_id(name)
        .await
        .ok()
}

/// Connect to the session bus, recovering from a stale `guid=` in
/// `DBUS_SESSION_BUS_ADDRESS`.
///
/// A tmux/screen server (or any process) that survives logout keeps the
/// *previous* session bus's address — same `unix:path=$XDG_RUNTIME_DIR/bus`,
/// but with the old bus's `guid=`. libdbus/GIO ignore the guid hint and just
/// connect; zbus verifies it and refuses ("Server GUID mismatch"). Since the
/// socket path is authoritative and the guid is only an optional hint, on that
/// specific failure we retry once with the guid stripped — matching every
/// other D-Bus client — rather than dropping a working session to the
/// notification fallback.
///
/// `Connection::session()` alone would hard-fail in the stale-guid
/// environment.
async fn connect_session() -> zbus::Result<Connection> {
    match Connection::session().await {
        Err(zbus::Error::Handshake(msg)) if msg.contains("GUID mismatch") => {
            let Some(address) = sanitized_session_address() else {
                return Err(zbus::Error::Handshake(msg));
            };
            myna_core::info_log!(
                "dbus",
                "DBUS_SESSION_BUS_ADDRESS carries a stale guid (survived logout, \
                 e.g. tmux/screen); retrying at the socket path without it"
            );
            zbus::conn::Builder::address(address.as_str()).build().await
        }
        other => other,
    }
}

/// `DBUS_SESSION_BUS_ADDRESS` with every `guid=…` hint dropped, or `None` when
/// the variable is unset or had no guid to strip (nothing to retry).
fn sanitized_session_address() -> Option<String> {
    let raw = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    let stripped = strip_guid(&raw);
    (stripped != raw).then_some(stripped)
}

/// Drop `guid=` key/value pairs from a D-Bus address (`;`-separated entries,
/// each `transport:key=val,key=val`). Pure, for the unit test.
fn strip_guid(address: &str) -> String {
    address
        .split(';')
        .map(|entry| {
            entry
                .split(',')
                .filter(|kv| !kv.starts_with("guid="))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[async_trait]
impl Bus for ZbusBus {
    async fn set_property(&mut self, name: &str, value: PropertyValue) {
        let result = async {
            // Update the served snapshot, then emit PropertiesChanged with the
            // fresh value via the macro-generated helper.
            {
                let mut served = self
                    .served
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match (name, &value) {
                    ("State", PropertyValue::Str(s)) => served.state.clone_from(s),
                    ("StatusMessage", PropertyValue::Str(s)) => served.status_message.clone_from(s),
                    ("AudioRms", PropertyValue::F64(d)) => served.audio_rms = *d,
                    ("AudioPeak", PropertyValue::F64(d)) => served.audio_peak = *d,
                    ("HudStyle", PropertyValue::Str(s)) => served.hud_style.clone_from(s),
                    ("Activation", PropertyValue::Str(s)) => served.activation.clone_from(s),
                    ("AudioDroppedNotActive", PropertyValue::U64(v)) => {
                        served.audio_dropped_not_active = *v;
                    }
                    ("InputOffset", PropertyValue::F64(v)) => served.input_offset = *v,
                    ("InputNoiseFloor", PropertyValue::F64(v)) => served.input_noise_floor = *v,
                    ("InputSpeechLevel", PropertyValue::F64(v)) => served.input_speech_level = *v,
                    ("InputSnr", PropertyValue::F64(v)) => served.input_snr = *v,
                    ("LastError", PropertyValue::Str(s)) => served.last_error.clone_from(s),
                    ("LastErrorDetail", PropertyValue::Str(s)) => {
                        served.last_error_detail.clone_from(s);
                    }
                    ("LastErrorTime", PropertyValue::I64(v)) => served.last_error_time = *v,
                    ("BackendWarning", PropertyValue::Str(s)) => {
                        served.backend_warning.clone_from(s);
                    }

                    ("DraftText", PropertyValue::Str(s)) => served.draft_text.clone_from(s),
                    ("DraftTail", PropertyValue::Str(s)) => served.draft_tail.clone_from(s),
                    ("ActiveChain", PropertyValue::Str(s)) => served.active_chain.clone_from(s),
                    ("TextModels", PropertyValue::Str(s)) => served.text_models.clone_from(s),
                    ("Voices", PropertyValue::Str(s)) => served.voices.clone_from(s),
                    ("ModelEngines", PropertyValue::Str(s)) => served.model_engines.clone_from(s),
                    ("Features", PropertyValue::Str(s)) => served.features.clone_from(s),
                    ("Activity", PropertyValue::Str(s)) => served.activity.clone_from(s),
                    ("Announcement", PropertyValue::Str(s)) => served.announcement.clone_from(s),
                    ("CaptionsLook", PropertyValue::Str(s)) => served.captions_look.clone_from(s),
                    ("Setup", PropertyValue::Str(s)) => served.setup.clone_from(s),
                    _ => {
                        myna_core::dbg_log!("dbus", "ignoring unknown property set: {name}");
                        return Ok(());
                    }
                }
            }
            let iface_ref = self
                .conn
                .object_server()
                .interface::<_, DictationObject>(OBJECT_PATH)
                .await?;
            let iface = iface_ref.get().await;
            let emitter = iface_ref.signal_emitter();
            match name {
                "State" => iface.state_changed(emitter).await,
                "StatusMessage" => iface.status_message_changed(emitter).await,
                "AudioRms" => iface.audio_rms_changed(emitter).await,
                "AudioPeak" => iface.audio_peak_changed(emitter).await,
                "HudStyle" => iface.hud_style_changed(emitter).await,
                "Activation" => iface.activation_changed(emitter).await,
                "AudioDroppedNotActive" => iface.audio_dropped_not_active_changed(emitter).await,
                "InputOffset" => iface.input_offset_changed(emitter).await,
                "InputNoiseFloor" => iface.input_noise_floor_changed(emitter).await,
                "InputSpeechLevel" => iface.input_speech_level_changed(emitter).await,
                "InputSnr" => iface.input_snr_changed(emitter).await,
                "LastError" => iface.last_error_changed(emitter).await,
                "LastErrorDetail" => iface.last_error_detail_changed(emitter).await,
                "LastErrorTime" => iface.last_error_time_changed(emitter).await,
                "BackendWarning" => iface.backend_warning_changed(emitter).await,

                "DraftText" => iface.draft_text_changed(emitter).await,
                "DraftTail" => iface.draft_tail_changed(emitter).await,
                "ActiveChain" => iface.active_chain_changed(emitter).await,
                "TextModels" => iface.text_models_changed(emitter).await,
                "Voices" => iface.voices_changed(emitter).await,
                "ModelEngines" => iface.model_engines_changed(emitter).await,
                "Features" => iface.features_changed(emitter).await,
                "Activity" => iface.activity_changed(emitter).await,
                "Announcement" => iface.announcement_changed(emitter).await,
                "CaptionsLook" => iface.captions_look_changed(emitter).await,
                "Setup" => iface.setup_changed(emitter).await,
                _ => Ok(()),
            }
        }
        .await;
        if let Err(e) = result {
            myna_core::dbg_log!("dbus", "property set {name} failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ClientRegistry, PreviewError, preview_sounds, shown, strip_guid, wire_state};
    use crate::live::Live;
    use crate::sound::player::Player;

    #[test]
    fn a_refusal_repeats_the_start_of_a_callers_string_and_no_more() {
        let long = "\u{1f399}".repeat(10_000);
        assert_eq!(shown(&long).chars().count(), 64);
        assert_eq!(shown("short"), "short");
        let Err(PreviewError::UnknownSoundSet(said)) = preview_sounds("idle", &long, None) else {
            panic!("an unknown set is refused");
        };
        assert!(said.len() < 400, "the refusal echoed {} bytes", said.len());
    }

    fn player() -> Player {
        Player::spawn_with_output(Live::new(myna_settings::SoundSet::Myna), |_| Ok(()))
            .expect("player thread")
    }

    fn bare() -> super::DictationObject {
        super::DictationObject {
            served: std::sync::Arc::new(std::sync::Mutex::new(super::ServedState::new())),
            trigger: None,
            binding: None,
            preview: None,
            clients: std::sync::Arc::default(),
            rescan: None,
            clipboard: None,
            files: None,
            activity: None,
            captions: None,
            engine_scans: std::sync::Arc::default(),
        }
    }

    /// Every served property reads back what the daemon published, so a
    /// getter wired to the wrong field is caught without a bus.
    #[test]
    fn each_property_reads_its_own_field() {
        let object = bare();
        {
            let mut s = object.served.lock().unwrap();
            s.state = "recording".into();
            s.audio_rms = 0.25;
            s.audio_peak = 0.5;
            s.audio_dropped_not_active = 7;
            s.input_offset = 0.01;
            s.input_noise_floor = -60.0;
            s.input_speech_level = -20.0;
            s.input_snr = 40.0;
            s.status_message = "status".into();
            s.activation = "control".into();
            s.last_error = "error".into();
            s.last_error_detail = "detail".into();
            s.last_error_time = 99;
            s.backend_warning = "warning".into();
            s.hud_style = "bars".into();
            s.draft_text = "draft".into();
            s.draft_tail = "tail".into();
            s.text_models = "models".into();
            s.voices = "voices".into();
            s.model_engines = "engines".into();
            s.features = "features".into();
            s.clipboard_request = "clip".into();
            s.file_result = "file".into();
            s.captions = "captions".into();
            s.caption_status = "caption-status".into();
            s.captions_look = "look".into();
            s.setup = "setup".into();
            s.activity = "activity".into();
            s.packaging = "packaging".into();
            s.announcement = "announcement".into();
            s.active_chain = "chain".into();
        }
        assert_eq!(object.state(), "recording");
        assert!((object.audio_rms() - 0.25).abs() < f64::EPSILON);
        assert!((object.audio_peak() - 0.5).abs() < f64::EPSILON);
        assert_eq!(object.audio_dropped_not_active(), 7);
        assert!((object.input_offset() - 0.01).abs() < f64::EPSILON);
        assert!((object.input_noise_floor() + 60.0).abs() < f64::EPSILON);
        assert!((object.input_speech_level() + 20.0).abs() < f64::EPSILON);
        assert!((object.input_snr() - 40.0).abs() < f64::EPSILON);
        assert_eq!(object.status_message(), "status");
        assert_eq!(object.activation(), "control");
        assert_eq!(object.last_error(), "error");
        assert_eq!(object.last_error_detail(), "detail");
        assert_eq!(object.last_error_time(), 99);
        assert_eq!(object.backend_warning(), "warning");
        assert_eq!(object.hud_style(), "bars");
        assert_eq!(object.draft_text(), "draft");
        assert_eq!(object.draft_tail(), "tail");
        assert_eq!(object.text_models(), "models");
        assert_eq!(object.voices(), "voices");
        assert_eq!(object.model_engines(), "engines");
        assert_eq!(object.features(), "features");
        assert_eq!(object.clipboard_request(), "clip");
        assert_eq!(object.file_result(), "file");
        assert_eq!(object.captions(), "captions");
        assert_eq!(object.caption_status(), "caption-status");
        assert_eq!(object.captions_look(), "look");
        assert_eq!(object.setup(), "setup");
        assert_eq!(object.activity(), "activity");
        assert_eq!(object.packaging(), "packaging");
        assert_eq!(object.announcement(), "announcement");
        assert_eq!(object.active_chain(), "chain");
    }

    /// Without the parts a call needs, each method answers instead of
    /// panicking: nothing to skip, no file, no clipboard, no captions.
    #[test]
    fn calls_without_their_parts_answer_quietly() {
        let object = bare();
        object.toggle();
        object.toggle_setup("any");
        object.escape();
        object.request_shortcut();
        object.clipboard_owned("1", true);
        object.scan_text_models();
        assert!(!object.skip_step());
        assert!(!object.stop_file());
        assert!(object.take_clipboard("1").is_err());
        assert_eq!(object.captions_past("a", 0), "");
        let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(read));
        assert!(object.transcribe_file("s", "/x/y.txt", fd).is_err());
    }

    /// A scan request wakes the scanner, and a text rescan wakes its own.
    #[tokio::test]
    async fn scan_calls_wake_their_scanners() {
        let mut object = bare();
        let rescan = std::sync::Arc::new(tokio::sync::Notify::new());
        object.rescan = Some(std::sync::Arc::clone(&rescan));
        object.scan_model_engines();
        object.scan_text_models();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            object.engine_scans.notified(),
        )
        .await
        .expect("engine scan woken");
        tokio::time::timeout(std::time::Duration::from_secs(1), rescan.notified())
            .await
            .expect("text rescan woken");
    }

    /// A file name that is not an absolute path, or a job while a dictation
    /// runs, is refused before anything is queued.
    #[test]
    fn a_file_job_is_refused_for_a_bad_name_or_a_busy_dictation() {
        let mut object = bare();
        object.files = Some(std::sync::Arc::new(crate::files::FileJobs::default()));
        let pipe = || {
            let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
            zbus::OwnedFd::from(std::os::fd::OwnedFd::from(read))
        };
        let err = object
            .transcribe_file("s", "relative.txt", pipe())
            .unwrap_err();
        assert!(matches!(err, zbus::fdo::Error::InvalidArgs(_)), "{err}");
        object.served.lock().unwrap().state = "recording".into();
        let err = object.transcribe_file("s", "/x/y.txt", pipe()).unwrap_err();
        assert!(matches!(err, zbus::fdo::Error::Failed(m) if m.starts_with("busy")));
    }

    /// Explicit setup asks the binding without poking a dictation.
    #[tokio::test]
    async fn request_shortcut_asks_the_binding_without_poking() {
        use std::sync::{Arc, Mutex};
        let binding = crate::shortcut::portal::Binding::new();
        let object = super::DictationObject {
            served: Arc::new(Mutex::new(super::ServedState::new())),
            trigger: None,
            binding: Some(binding.clone()),
            preview: None,
            clients: Arc::default(),
            rescan: None,
            clipboard: None,
            files: None,
            activity: None,
            captions: None,
            engine_scans: Arc::default(),
        };
        object.request_shortcut();
        assert_eq!(binding.phase(), crate::shortcut::portal::Phase::Requested);
    }

    /// A file is a job of its own: it never pokes the trigger, which would
    /// start a dictation (pill, cues, microphone path).
    #[tokio::test]
    async fn a_file_job_never_pokes_the_dictation_trigger() {
        use std::sync::{Arc, Mutex};
        let trigger = crate::shortcut::control::ControlTrigger::new();
        let poke = trigger.poke();
        let pokes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        trigger.hear(myna_platform::text_input::Activation::new({
            let pokes = Arc::clone(&pokes);
            move || {
                pokes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }));
        let files = Arc::new(crate::files::FileJobs::default());
        let object = super::DictationObject {
            served: Arc::new(Mutex::new(super::ServedState::new())),
            trigger: Some(poke.clone()),
            binding: None,
            preview: None,
            clients: Arc::default(),
            rescan: None,
            engine_scans: Arc::default(),
            clipboard: None,
            files: Some(Arc::clone(&files)),
            activity: None,
            captions: None,
        };
        let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(read));
        object
            .transcribe_file("files", "/run/user/1000/doc/ab/talk.txt", fd)
            .unwrap();
        assert_eq!(files.setup().as_deref(), Some("files"));
        assert_eq!(poke.requested().get(), None, "no press was asked for");
        assert_eq!(
            pokes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the trigger was never poked"
        );
        drop(trigger);
    }

    /// The next file must not read the last one's result ("Not saved"
    /// for a file that is still being transcribed).
    #[tokio::test]
    async fn a_new_file_job_clears_the_result_of_the_one_before() {
        use std::sync::{Arc, Mutex};
        let served = Arc::new(Mutex::new(super::ServedState::new()));
        served.lock().unwrap().file_result =
            r#"{"name":"a.txt","ok":false,"message":"Not saved"}"#.into();
        let object = super::DictationObject {
            served: Arc::clone(&served),
            trigger: None,
            binding: None,
            preview: None,
            clients: Arc::default(),
            rescan: None,
            engine_scans: Arc::default(),
            clipboard: None,
            files: Some(Arc::new(crate::files::FileJobs::default())),
            activity: None,
            captions: None,
        };
        let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(read));
        object
            .transcribe_file("files", "/run/user/1000/doc/ab/talk.txt", fd)
            .unwrap();
        assert_eq!(object.file_result(), "");
    }

    /// Between sessions every set previews, whatever is showing.
    #[test]
    fn a_preview_plays_between_sessions() {
        for state in [wire_state::IDLE, wire_state::NOTICE, wire_state::ERROR] {
            for set in myna_settings::SoundSet::ALL {
                let player = player();
                let result = preview_sounds(state, set.nick(), Some(&player.previewer()));
                assert!(result.is_ok(), "{state} {set:?}: {result:?}");
            }
        }
    }

    /// From the press to the end of the session the microphone may be open,
    /// so nothing plays, the player not even asked.
    #[test]
    fn a_preview_during_a_session_is_refused() {
        let player = player();
        for state in [
            wire_state::LOADING,
            wire_state::RECORDING,
            wire_state::TRANSCRIBING,
            wire_state::FINALIZING,
        ] {
            let result = preview_sounds(state, "myna", Some(&player.previewer()));
            assert!(matches!(result, Err(PreviewError::Busy(_))), "{state}");
        }
        assert!(preview_sounds(wire_state::IDLE, "myna", Some(&player.previewer())).is_ok());
    }

    #[test]
    fn a_preview_of_an_unknown_set_is_refused() {
        let player = player();
        let result = preview_sounds(wire_state::IDLE, "kazoo", Some(&player.previewer()));
        assert!(matches!(result, Err(PreviewError::UnknownSoundSet(_))));
        assert!(preview_sounds(wire_state::IDLE, "myna", Some(&player.previewer())).is_ok());
    }

    #[test]
    fn without_a_player_a_preview_says_so() {
        let result = preview_sounds(wire_state::IDLE, "myna", None);
        assert!(matches!(result, Err(PreviewError::NoPlayer(_))));
    }

    #[test]
    fn a_preview_during_a_preview_is_refused() {
        let player = player();
        let previewer = player.previewer();
        // The output never returns, so the first preview holds the player.
        let (_hold, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let busy = Player::spawn_with_output(Live::new(myna_settings::SoundSet::Myna), move |_| {
            let _received = held.lock().unwrap().recv();
            Ok(())
        })
        .expect("player thread");
        assert!(preview_sounds(wire_state::IDLE, "hum", Some(&busy.previewer())).is_ok());
        let again = preview_sounds(wire_state::IDLE, "tine", Some(&busy.previewer()));
        assert!(matches!(again, Err(PreviewError::AlreadyPlaying(_))));
        assert!(preview_sounds(wire_state::IDLE, "tine", Some(&previewer)).is_ok());
    }

    /// The error names are the contract Myna Settings matches on.
    #[test]
    fn preview_errors_carry_their_names_on_the_wire() {
        use zbus::DBusError;
        for (error, name) in [
            (PreviewError::Busy(String::new()), "Busy"),
            (
                PreviewError::AlreadyPlaying(String::new()),
                "AlreadyPlaying",
            ),
            (
                PreviewError::UnknownSoundSet(String::new()),
                "UnknownSoundSet",
            ),
            (PreviewError::NoPlayer(String::new()), "NoPlayer"),
        ] {
            assert_eq!(
                error.name().as_str(),
                format!("com.canonical.Myna.Dictation.Error.{name}")
            );
        }
    }

    #[test]
    fn client_registry_tracks_sender_and_prunes() {
        let registry = ClientRegistry::default();
        assert!(!registry.has_clients());
        assert_eq!(registry.len(), 0);

        // Register two clients.
        assert_eq!(registry.insert(":1.10".into()), 1);
        assert!(registry.has_clients());
        assert_eq!(registry.insert(":1.21".into()), 2);
        assert_eq!(registry.len(), 2);
        // Idempotent.
        assert_eq!(registry.insert(":1.10".into()), 2);

        // Unregister one.
        assert_eq!(registry.remove(":1.10"), 1);
        assert!(registry.has_clients());
        // Prune via NameOwnerChanged (vanished without unregister).
        assert!(registry.remove_if_present(":1.21"));
        assert!(!registry.has_clients());
        assert_eq!(registry.len(), 0);
        // No-op if not present.
        assert!(!registry.remove_if_present(":1.99"));
    }

    #[test]
    fn strip_guid_removes_the_stale_hint_keeps_the_path() {
        assert_eq!(
            strip_guid("unix:path=/run/user/1000/bus,guid=07b3a7a2051b7e37"),
            "unix:path=/run/user/1000/bus"
        );
    }

    #[test]
    fn strip_guid_is_a_noop_without_a_guid() {
        let addr = "unix:path=/run/user/1000/bus";
        assert_eq!(strip_guid(addr), addr);
    }

    #[test]
    fn strip_guid_handles_multiple_address_entries() {
        // dbus-daemon emits the guid as a trailing param; a bus address may
        // list several `;`-separated entries.
        assert_eq!(
            strip_guid(
                "unix:path=/run/user/1000/bus,guid=deadbeef;unix:abstract=/tmp/foo,guid=cafe"
            ),
            "unix:path=/run/user/1000/bus;unix:abstract=/tmp/foo"
        );
    }

    /// The committed description of the public interface is what the code
    /// serves. `MYNA_UPDATE_API=1` rewrites it (`make api`).
    #[test]
    fn the_committed_interface_description_is_what_the_daemon_serves() {
        let mut xml = String::from("<!-- Generated by `make api`; do not edit. -->\n");
        zbus::object_server::Interface::introspect_to_writer(&bare(), &mut xml, 0);
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../api/dbus-dictation.xml");
        if std::env::var_os("MYNA_UPDATE_API").is_some() {
            std::fs::write(&path, &xml).expect("write api/dbus-dictation.xml");
        }
        let committed = std::fs::read_to_string(&path).expect("api/dbus-dictation.xml");
        assert_eq!(
            committed, xml,
            "api/dbus-dictation.xml is stale: run `make api` and commit it"
        );
    }
}
