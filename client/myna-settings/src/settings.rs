//! Client settings: the persisted dictation preferences under one `GSettings`
//! schema.
//!
//! ## Where it lives
//!
//! The API is **`GSettings`**, schema `com.canonical.Myna.Dictation`
//! (`client/data/glib-2.0/schemas/`), over glib's keyfile backend at the
//! path [`store_path`] names: XDG rules, `$MYNA_CONFIG_DIR` first. A
//! packaging that keeps the store elsewhere sets that environment when it
//! launches the app (the snap: `myna-snap/snap/snapcraft.yaml`). Live reload
//! is the keyfile backend's own file monitor, which is what [`watch`] rides
//! on; the tests below drive that same backend directly.
//!
//! Nothing here fails hard. A machine without the schema installed (an
//! unpackaged build on a box where `make install-schema` was never run) reads
//! defaults, exactly as a missing file did.

use std::path::PathBuf;

use gio::glib;
use gio::prelude::{SettingsExt, SettingsExtManual};

use myna_core::{SoundSet, StreamingMode};
use myna_graphs::graphs::Graphs;

/// The schema every myna client settings key lives under.
pub const SCHEMA_ID: &str = "com.canonical.Myna.Dictation";

/// The persisted streaming-mode preference.
pub const KEY_STREAMING_MODE: &str = "streaming-mode";

/// The spoken language passed to the backend; empty means "backend decides".
pub const KEY_LANGUAGE: &str = "language";

/// The HUD indicator style: `bar` (accent level bar), `ribbon` (GPU wave) or
/// `vumeter` (segmented bar).
pub const KEY_HUD_STYLE: &str = "hud-style";

/// The `hud-style` the schema defaults to. Duplicated from the schema so the
/// value survives a machine with no schema installed, which is exactly when
/// [`Settings::hud_style`] reads `None`.
pub const DEFAULT_HUD_STYLE: &str = "bar";

/// How long a toggle session may go without voice before the daemon ends it
/// on its own, in seconds; `0` turns the timeout off.
pub const KEY_SILENCE_TIMEOUT: &str = "silence-timeout";

/// Whether the daemon plays a theme sound when a session starts, stops or
/// fails.
pub const KEY_SOUNDS: &str = "sounds";

/// Allow command-generated line breaks in chat-like fields. On by default;
/// users can turn this off where a break sends the message.
pub const KEY_CHAT_NEWLINES: &str = "chat-newlines";

/// Allow command-generated line breaks in terminals. Off by default: a
/// terminal runs the line it gets a break after.
pub const KEY_TERMINAL_NEWLINES: &str = "terminal-newlines";

/// The schema default for [`KEY_SOUNDS`], and what a machine with no schema
/// installed gets.
pub const DEFAULT_SOUNDS: bool = true;

/// Which set of cues the daemon plays.
pub const KEY_SOUND_SET: &str = "sound-set";

/// The schema default for [`KEY_SILENCE_TIMEOUT`], also what a machine with
/// no schema installed gets - a forgotten session should end there too.
pub const DEFAULT_SILENCE_TIMEOUT_SECS: u32 = 30;

/// The user's local dictionary: names and jargon a backend biases
/// recognition toward (GitHub issue #1). Raw as stored; every session runs
/// it through [`myna_core::session::normalize_keywords`] as it opens, so a
/// setting that has drifted past the server's limits never fails a session.
pub const KEY_VOCABULARY: &str = "vocabulary";

/// The settings, as a plain value: read once, no live binding. Callers that
/// want change notification should hold a [`Store`] instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The user's explicit choice, `None` when the key holds no user value.
    /// Unset is not "streaming": [`myna_core::effective_mode`] turns it into the
    /// backend's default.
    pub streaming_mode: Option<StreamingMode>,
    /// `None` where the key is empty - "unset" and "" are the same intent, and
    /// `GSettings` has no null.
    pub language: Option<String>,
    /// The HUD indicator style nick (`bar` | `ribbon` | `vumeter`), or `None` when
    /// unset (the schema default applies).
    pub hud_style: Option<String>,
    /// Seconds of silence after which a toggle session ends itself; `0` = never.
    pub silence_timeout: u32,
    /// Whether a session's start, stop and failure are heard as well as seen.
    pub sounds: bool,
    /// Whether chat-like fields keep processing steps' line breaks.
    pub chat_newlines: bool,
    /// Which cues are heard.
    pub sound_set: SoundSet,
    /// The user's local dictionary, raw (unnormalized) as stored.
    pub vocabulary: Vec<String>,
    /// The saved processing graphs and the one in use.
    pub processing: Graphs,
    /// Ids of the captions graphs switched on; none by default.
    pub enabled_captions: Vec<String>,
    /// How the captions look, each part `None` until the user sets it.
    pub captions_look: crate::captions_look::Look,
    /// Where what the captions hear is saved; `None` while it is not.
    pub captions_audio: Option<PathBuf>,
    /// Characters of earlier captions that can be scrolled back to.
    pub captions_scrollback: usize,
    /// The snap a graph naming no model of its own runs on; `None` for
    /// the only one connected.
    pub speech_model: Option<String>,
    /// Whether processed dictations are recorded, as heard and as typed.
    pub processing_history: bool,
    /// Seconds the record keeps a dictation.
    pub history_keep: u64,
}

/// What a machine with no schema installed reads: every key's schema default.
impl Default for Settings {
    fn default() -> Self {
        Self {
            streaming_mode: None,
            language: None,
            hud_style: None,
            silence_timeout: DEFAULT_SILENCE_TIMEOUT_SECS,
            sounds: DEFAULT_SOUNDS,
            chat_newlines: true,
            sound_set: SoundSet::default(),
            vocabulary: Vec::new(),
            processing: Graphs::default(),
            enabled_captions: Vec::new(),
            captions_look: crate::captions_look::Look::default(),
            captions_audio: None,
            captions_scrollback: crate::captions_scrollback::DEFAULT,
            speech_model: None,
            processing_history: false,
            history_keep: crate::history::DEFAULT_KEEP_SECS,
        }
    }
}

impl Settings {
    /// Read the store. A missing schema or an unreadable backend yields
    /// defaults - a broken settings store must never break
    /// dictation.
    pub fn load() -> Self {
        Self::read(Store::open())
    }

    /// [`load`](Self::load) from the keyfile at `path`, for a process whose
    /// store is not where its own environment says.
    pub fn load_from(path: &std::path::Path) -> Self {
        Self::read(Store::open_at(path))
    }

    fn read(store: Option<Store>) -> Self {
        store.map_or_else(Self::default, |store| Self::from_store(&store))
    }

    /// Read every key out of an open store. One reader, so [`load`](Self::load)
    /// at startup and [`watch`] on every change cannot answer differently.
    /// A key the installed schema lacks reads its default here.
    fn from_store(store: &Store) -> Self {
        let default = Self::default();
        Self {
            streaming_mode: store.streaming_mode(),
            language: store.text(KEY_LANGUAGE),
            hud_style: store.text(KEY_HUD_STYLE),
            silence_timeout: store
                .seconds(KEY_SILENCE_TIMEOUT)
                .unwrap_or(default.silence_timeout),
            sounds: store.flag(KEY_SOUNDS).unwrap_or(default.sounds),
            chat_newlines: store
                .flag(KEY_CHAT_NEWLINES)
                .unwrap_or(default.chat_newlines),
            sound_set: store
                .text(KEY_SOUND_SET)
                .as_deref()
                .and_then(SoundSet::from_nick)
                .unwrap_or(default.sound_set),
            vocabulary: store.strings(KEY_VOCABULARY).unwrap_or(default.vocabulary),
            processing: crate::graphs::read(&store.settings),
            enabled_captions: store
                .strings(myna_graphs::graphs::KEY_ENABLED_CAPTIONS)
                .unwrap_or(default.enabled_captions),
            captions_look: crate::captions_look::Look::from_store(store),
            captions_audio: crate::captions_audio::from_store(store),
            captions_scrollback: crate::captions_scrollback::from_store(store),
            speech_model: store.text(myna_graphs::graphs::KEY_SPEECH_MODEL),
            processing_history: store
                .flag(crate::history::KEY_PROCESSING_HISTORY)
                .unwrap_or(default.processing_history),
            history_keep: match (
                store.seconds(crate::history::KEY_KEEP),
                store.text(crate::history::KEY_KEEP_UNIT),
            ) {
                (Some(count), Some(unit)) => crate::history::keep(count, &unit),
                _ => default.history_keep,
            },
        }
    }
}

/// A live handle on the settings store.
///
/// Every read answers `None` for a key the installed schema lacks, where `GLib`
/// would abort: a binary can be newer than the schema it runs against.
///
/// Deliberately not `Send`: `gio::Settings` is a `GObject` bound to the thread
/// that made it. Read it where you need it (both binaries do so once, at
/// startup) rather than passing it around.
#[derive(Debug)]
pub struct Store {
    settings: gio::Settings,
}

impl Store {
    /// Open the store, or `None` when the schema is not installed.
    ///
    /// The lookup is what makes this safe: `gio::Settings::new` *aborts* the
    /// process on an unknown schema id, which is not an acceptable failure
    /// mode for a dictation daemon that starts before the desktop does.
    pub fn open() -> Option<Self> {
        Self::open_at(&store_path()?)
    }

    /// [`open`](Self::open) the keyfile at `path`.
    pub fn open_at(path: &std::path::Path) -> Option<Self> {
        let source = gio::SettingsSchemaSource::default()?;
        let schema = source.lookup(SCHEMA_ID, true)?;
        let backend = gio::functions::keyfile_settings_backend_new(path.to_str()?, "/", None);
        Some(Self {
            settings: gio::Settings::new_full(&schema, Some(&backend), None),
        })
    }

    /// The `gio::Settings` behind this store, for writers of several keys.
    pub fn gio(&self) -> &gio::Settings {
        &self.settings
    }

    /// Wrap the `gio::Settings` a signal handed back. The same `GObject`, one
    /// reference further on, so it stays on the thread that made it.
    fn from_settings(settings: &gio::Settings) -> Self {
        Self {
            settings: settings.clone(),
        }
    }

    /// The user's choice, or `None` when the key holds no user value. A
    /// written value equal to the schema default is still a choice, and a
    /// value outside the schema enum (the retired `auto`) is none.
    pub fn streaming_mode(&self) -> Option<StreamingMode> {
        self.has(KEY_STREAMING_MODE)?;
        self.settings
            .user_value(KEY_STREAMING_MODE)?
            .str()
            .and_then(mode_from_nick)
    }

    /// A string-valued key, with empty read as absent: a user clearing a field
    /// in a settings UI writes `""`, and that has to mean the same as never
    /// having set it.
    pub fn text(&self, key: &str) -> Option<String> {
        self.has(key)?;
        let value = self.settings.string(key).to_string();
        (!value.is_empty()).then_some(value)
    }

    /// An unsigned-seconds key. The schema bounds it; nothing to interpret.
    pub fn seconds(&self, key: &str) -> Option<u32> {
        self.has(key).map(|()| self.settings.uint(key))
    }

    pub fn flag(&self, key: &str) -> Option<bool> {
        self.has(key).map(|()| self.settings.boolean(key))
    }

    /// What the user stored under a string key, `None` when they never did
    /// (or the schema lacks it): unlike [`text`](Self::text), a value equal
    /// to the schema default still counts.
    pub fn stored_text(&self, key: &str) -> Option<String> {
        self.has(key)?;
        self.settings.user_value(key)?.str().map(str::to_owned)
    }

    /// The same for a `b` key.
    pub fn stored_flag(&self, key: &str) -> Option<bool> {
        self.has(key)?;
        self.settings.user_value(key)?.get::<bool>()
    }

    /// The same for an `(ss)` key.
    pub fn stored_pair(&self, key: &str) -> Option<(String, String)> {
        self.has(key)?;
        self.settings.user_value(key)?.get::<(String, String)>()
    }

    /// The same for an `i` key.
    pub fn stored_int(&self, key: &str) -> Option<i32> {
        self.has(key)?;
        self.settings.user_value(key)?.get::<i32>()
    }

    /// A string-array-valued key (`as`), as a plain `Vec<String>`; an unset
    /// key reads the schema default (`[]`).
    pub fn strings(&self, key: &str) -> Option<Vec<String>> {
        self.has(key)?;
        Some(
            self.settings
                .strv(key)
                .iter()
                .map(ToString::to_string)
                .collect(),
        )
    }

    fn has(&self, key: &str) -> Option<()> {
        self.settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
            .then_some(())
    }
}

/// The one settings file, for every process that reads or writes it:
/// [`myna_core::store::keyfile_path`]. There is no dconf path: two stores is
/// how `hud-style` came to be writable in the Settings app and invisible to
/// the HUD.
///
/// Always an explicit backend, never `g_settings_backend_get_default`: that is
/// a *process singleton* created by the first `GSettings` object on whatever
/// thread and main context that thread happens to have, and the keyfile
/// backend's live-reload monitor dispatches on the context captured at that
/// moment. A process whose first read happens on a context-free main thread
/// (the daemon's tokio main) would get a monitor that is never dispatched:
/// reads work, and no change is ever delivered (observed live with the snap's
/// glib 2.80). One backend per [`Store`] puts each store's monitor on the
/// thread that owns the store - for [`watch`], the watcher thread with its
/// running loop.
pub fn store_path() -> Option<PathBuf> {
    myna_core::store::keyfile_path()
}

/// A live subscription to the store: every change re-reads the whole
/// [`Settings`] value and hands it to the callback.
///
/// Reading the settings once at startup made a *restart* the only way to be
/// heard, for every writer there is - `gsettings`, `myna config`, a Settings
/// page, another snap growing a configuration API (T54). `GSettings` already
/// broadcasts its changes, so the subscription belongs next to the store
/// rather than in each writer, which would otherwise need the daemon's unit
/// name and the right to restart it.
///
/// Dropping this stops the watch and joins its thread.
#[derive(Debug)]
pub struct SettingsWatch {
    context: glib::MainContext,
    main_loop: glib::MainLoop,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SettingsWatch {
    fn drop(&mut self) {
        // Queued into the context rather than called directly: `quit` before
        // `run` is a no-op, and the thread has only reached `run` *after*
        // reporting itself ready - so calling it here could hang the join on
        // a loop that started a moment later.
        let main_loop = self.main_loop.clone();
        self.context.invoke(move || main_loop.quit());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            myna_core::dbg_log!("settings", "watcher thread panicked");
        }
    }
}

/// Watch the settings store, calling `on_change` with the new value whenever
/// any key changes. `None` when the schema is not installed - the same
/// condition under which [`Settings::load`] reads defaults, and equally not a
/// failure: there is simply nothing to watch.
///
/// Returning implies the subscription is live, so a change made immediately
/// after this call cannot be missed.
pub fn watch(on_change: impl Fn(Settings) + Send + 'static) -> Option<SettingsWatch> {
    watch_with(Store::open, on_change)
}

/// The watcher proper, over an injectable store so the tests can drive a
/// memory backend instead of the machine's dconf.
///
/// The thread exists because of what the notification needs: `GSettings`
/// delivers `changed` into the `GLib` main context that was thread-default when
/// the object was made, and the daemon's main thread is a tokio runtime with
/// no `GLib` loop on it. [`Store`] is not `Send`, so the thread opens its own
/// rather than being handed one.
fn watch_with(
    open: impl FnOnce() -> Option<Store> + Send + 'static,
    on_change: impl Fn(Settings) + Send + 'static,
) -> Option<SettingsWatch> {
    let context = glib::MainContext::new();
    let main_loop = glib::MainLoop::new(Some(&context), false);
    // Rendezvous, not a queue: `watch` promises a live subscription, so it
    // waits here until the handler is connected (or the store turned out not
    // to exist).
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<bool>(0);

    let thread = std::thread::Builder::new()
        .name("myna-settings".into())
        .spawn({
            let (context, main_loop) = (context.clone(), main_loop.clone());
            move || {
                // The context has to be this thread's default *around* both
                // the `Settings` construction and the loop, which is exactly
                // the scope `with_thread_default` gives. Failing to acquire it
                // drops `ready_tx` unsent, which `watch_with` reads as "no
                // watch" - the same answer as a missing schema.
                if context
                    .with_thread_default(move || {
                        let Some(store) = open() else {
                            if ready_tx.send(false).is_err() {
                                myna_core::dbg_log!(
                                    "settings",
                                    "watcher caller dropped before ready"
                                );
                            }
                            return;
                        };
                        // Once per change event, so keys written together (a
                        // graph edit) are read once, whole.
                        crate::graphs::on_change_event(&store.settings, move |settings| {
                            myna_core::dbg_log!("settings", "changed");
                            on_change(Settings::from_store(&Store::from_settings(settings)));
                        });
                        if ready_tx.send(true).is_err() {
                            myna_core::dbg_log!("settings", "watcher caller dropped before loop");
                        }
                        main_loop.run();
                    })
                    .is_err()
                {
                    myna_core::dbg_log!(
                        "settings",
                        "failed to acquire thread-default main context"
                    );
                }
            }
        })
        .ok()?;

    match ready_rx.recv() {
        Ok(true) => Some(SettingsWatch {
            context,
            main_loop,
            thread: Some(thread),
        }),
        // The thread is already returning; nothing to join against.
        _ => None,
    }
}

fn mode_from_nick(nick: &str) -> Option<StreamingMode> {
    match nick {
        "streaming" => Some(StreamingMode::Streaming),
        "batch" => Some(StreamingMode::Batch),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// The enum nicks in the schema. Kept next to their parser so the two
    /// cannot drift, and deliberately not derived from the serde names: the
    /// wire spelling and the settings spelling are separate contracts that
    /// happen to agree.
    fn mode_nick(mode: StreamingMode) -> &'static str {
        match mode {
            StreamingMode::Streaming => "streaming",
            StreamingMode::Batch => "batch",
        }
    }

    fn test_schema() -> gio::SettingsSchema {
        gio::SettingsSchemaSource::from_directory(
            std::path::Path::new(env!("MYNA_TEST_SCHEMA_DIR")),
            None,
            true,
        )
        .expect("compiled test schema (build.rs)")
        .lookup(SCHEMA_ID, true)
        .expect("the shipped schema declares SCHEMA_ID")
    }

    /// A store of its own: no dconf, no user state, nothing shared between
    /// tests. The production path differs only in where the schema and the
    /// backend come from.
    fn test_store() -> Store {
        Store {
            settings: gio::Settings::new_full(
                &test_schema(),
                Some(&gio::functions::memory_settings_backend_new()),
                None,
            ),
        }
    }

    /// A store over a keyfile at `path`, which is how the watcher test gets
    /// *two* stores over one set of values: a memory backend is private to the
    /// object that made it, and a `SettingsBackend` is a `GObject` that cannot
    /// cross to the watcher thread anyway. Two independent backends over one
    /// file is also the shape production has - two processes over one
    /// keyfile - rather than one object shared behind a mutex.
    fn store_on(path: &std::path::Path) -> Store {
        let backend = gio::functions::keyfile_settings_backend_new(
            path.to_str().expect("utf-8 temp path"),
            "/com/canonical/myna/dictation/",
            // A group is required: with none, the keyfile backend treats keys
            // sitting directly under the root path as readonly.
            Some("dictation"),
        );
        Store {
            settings: gio::Settings::new_full(&test_schema(), Some(&backend), None),
        }
    }

    /// Write a mode the way any external writer would: straight through
    /// `gio::Settings`, with a sync so a change made just before an assert
    /// (or just before the process exits) is on disk.
    fn set_mode(store: &Store, mode: StreamingMode) {
        store
            .settings
            .set_string(KEY_STREAMING_MODE, mode_nick(mode))
            .expect("schema accepts nick");
        gio::Settings::sync();
    }

    /// T046: the preference round-trips through the settings store.
    #[test]
    fn settings_persist_across_load() {
        let store = test_store();
        set_mode(&store, StreamingMode::Batch);
        assert_eq!(store.streaming_mode(), Some(StreamingMode::Batch));
        set_mode(&store, StreamingMode::Streaming);
        assert_eq!(store.streaming_mode(), Some(StreamingMode::Streaming));
    }

    /// An untouched store holds no choice, so the backend's default applies;
    /// the no-schema fallback agrees.
    #[test]
    fn an_unset_key_is_no_choice() {
        assert_eq!(test_store().streaming_mode(), None);
        assert_eq!(Settings::default().streaming_mode, None);
    }

    /// Choosing the value that happens to be the schema default is still a
    /// choice, and only a reset gives it up.
    #[test]
    fn the_default_value_written_is_a_choice_until_reset() {
        let store = test_store();
        set_mode(&store, StreamingMode::Streaming);
        assert_eq!(store.streaming_mode(), Some(StreamingMode::Streaming));
        store.settings.reset(KEY_STREAMING_MODE);
        assert_eq!(store.streaming_mode(), None);
    }

    /// The resolver's fallback for an unknown backend is the schema default,
    /// so the two must not drift.
    #[test]
    fn the_unknown_backend_fallback_is_the_schema_default() {
        let default = test_store()
            .settings
            .default_value(KEY_STREAMING_MODE)
            .expect("the key has a default");
        assert_eq!(
            default.str().and_then(mode_from_nick),
            Some(myna_core::effective_mode(None, None).mode)
        );
    }

    /// The silence timeout's schema default and the no-schema fallback are
    /// one number, so a machine without the schema still ends a forgotten
    /// session; a written value reads back through `from_store`.
    #[test]
    fn silence_timeout_reads_the_schema_default_and_round_trips() {
        let store = test_store();
        assert_eq!(
            store.seconds(KEY_SILENCE_TIMEOUT),
            Some(DEFAULT_SILENCE_TIMEOUT_SECS)
        );
        assert_eq!(
            Settings::from_store(&store).silence_timeout,
            Settings::default().silence_timeout
        );
        assert!(store.settings.set_uint(KEY_SILENCE_TIMEOUT, 0).is_ok());
        assert_eq!(Settings::from_store(&store).silence_timeout, 0);
        assert!(store.settings.set_uint(KEY_SILENCE_TIMEOUT, 120).is_ok());
        assert_eq!(Settings::from_store(&store).silence_timeout, 120);
    }

    /// Sounds are on out of the box, with or without a schema, and turning
    /// them off reaches the value the daemon reads.
    #[test]
    fn sounds_read_the_schema_default_and_round_trip() {
        let store = test_store();
        assert_eq!(Settings::from_store(&store).sounds, DEFAULT_SOUNDS);
        assert_eq!(Settings::default().sounds, DEFAULT_SOUNDS);
        assert!(store.settings.set_boolean(KEY_SOUNDS, false).is_ok());
        assert!(!Settings::from_store(&store).sounds);
        assert!(store.settings.set_boolean(KEY_SOUNDS, true).is_ok());
        assert!(Settings::from_store(&store).sounds);
    }

    #[test]
    fn chat_newlines_are_on_by_default_and_round_trip() {
        let store = test_store();
        assert!(Settings::default().chat_newlines);
        assert!(Settings::from_store(&store).chat_newlines);
        assert!(store.settings.set_boolean(KEY_CHAT_NEWLINES, true).is_ok());
        assert!(Settings::from_store(&store).chat_newlines);
        assert!(store.settings.set_boolean(KEY_CHAT_NEWLINES, false).is_ok());
        assert!(!Settings::from_store(&store).chat_newlines);
    }

    /// The short tap is heard out of the box, with or without a schema, and a
    /// set picked in Settings reaches the value the daemon reads.
    #[test]
    fn sound_set_reads_the_schema_default_and_round_trips() {
        let store = test_store();
        assert_eq!(Settings::from_store(&store).sound_set, SoundSet::Dot);
        assert_eq!(Settings::default().sound_set, SoundSet::Dot);
        let default = store
            .settings
            .default_value(KEY_SOUND_SET)
            .expect("the key has a default");
        assert_eq!(default.str(), Some(SoundSet::default().nick()));
        for set in [SoundSet::Myna, SoundSet::Koto, SoundSet::Tine] {
            assert!(store.settings.set_string(KEY_SOUND_SET, set.nick()).is_ok());
            assert_eq!(Settings::from_store(&store).sound_set, set);
        }
    }

    /// The schema enum and [`SoundSet`] name the same sets: every nick this
    /// module produces is one the schema accepts, and the other way round.
    #[test]
    fn every_sound_set_nick_round_trips_through_the_schema() {
        let key = test_schema().key(KEY_SOUND_SET);
        let range = key.range();
        let (kind, nicks) = range.get::<(String, glib::Variant)>().unwrap();
        assert_eq!(kind, "enum");
        let nicks: Vec<String> = nicks.get().unwrap();
        assert_eq!(
            nicks,
            SoundSet::ALL.map(|set| set.nick().to_owned()).to_vec()
        );
        for set in SoundSet::ALL {
            assert_eq!(SoundSet::from_nick(set.nick()), Some(set));
        }
        assert_eq!(SoundSet::from_nick("kazoo"), None);
    }

    /// A user who saved the old default, or any other set, keeps it: the
    /// default only answers for a key nobody wrote.
    #[test]
    fn a_saved_sound_set_outlives_a_new_default() {
        let path = std::env::temp_dir().join(format!("myna-saved-set-{}.ini", std::process::id()));
        for (saved, expected) in [("tine", SoundSet::Tine), ("myna", SoundSet::Myna)] {
            std::fs::write(
                &path,
                format!("[dictation]\nsound-set='{saved}'\n"),
            )
            .unwrap();
            assert_eq!(Settings::from_store(&store_on(&path)).sound_set, expected);
        }
        std::fs::write(&path, "[dictation]\nsounds=true\n").unwrap();
        assert_eq!(
            Settings::from_store(&store_on(&path)).sound_set,
            SoundSet::Dot
        );
        drop(std::fs::remove_file(&path));
    }

    /// A hand edit can put anything in the keyfile; it reads as the default
    /// set, never as no sound.
    #[test]
    fn a_sound_set_outside_the_schema_reads_the_default() {
        let path = std::env::temp_dir().join(format!("myna-sound-set-{}.ini", std::process::id()));
        std::fs::write(&path, "[dictation]\nsound-set='kazoo'\n").unwrap();
        assert_eq!(
            Settings::from_store(&store_on(&path)).sound_set,
            SoundSet::default()
        );
        drop(std::fs::remove_file(&path));
    }

    /// An unset vocabulary reads empty, and a written list round-trips
    /// through `from_store` like every other key.
    #[test]
    fn vocabulary_reads_empty_and_round_trips() {
        let store = test_store();
        assert_eq!(store.strings(KEY_VOCABULARY), Some(Vec::new()));
        assert_eq!(
            Settings::from_store(&store).vocabulary,
            Vec::<String>::new()
        );
        assert!(
            store
                .settings
                .set_strv(KEY_VOCABULARY, ["kernel", "Siobhan"])
                .is_ok()
        );
        assert_eq!(
            Settings::from_store(&store).vocabulary,
            vec!["kernel".to_string(), "Siobhan".to_string()]
        );
    }

    /// The schema's nicks and this module's parser are one contract; a value
    /// the schema would reject must not be one we can produce.
    #[test]
    fn every_mode_nick_round_trips_through_the_schema() {
        let store = test_store();
        for mode in [StreamingMode::Streaming, StreamingMode::Batch] {
            set_mode(&store, mode);
            assert_eq!(store.streaming_mode(), Some(mode));
            assert_eq!(mode_from_nick(mode_nick(mode)), Some(mode));
        }
    }

    /// A nick this build does not know is no mode at all, never a guess.
    #[test]
    fn an_unknown_nick_is_no_mode() {
        assert_eq!(mode_from_nick("supersonic"), None);
    }

    /// A style retired from the schema can still sit in a user's keyfile, and
    /// a hand edit can put anything there; either must read as the default
    /// rather than reach the HUD as a nick the schema no longer has.
    #[test]
    fn a_hud_style_outside_the_schema_reads_the_default() {
        let path = std::env::temp_dir().join(format!("myna-hud-style-{}.ini", std::process::id()));
        for retired in ["progress", "hologram"] {
            std::fs::write(&path, format!("[dictation]\nhud-style='{retired}'\n")).unwrap();
            assert_eq!(
                Settings::from_store(&store_on(&path)).hud_style.as_deref(),
                Some(DEFAULT_HUD_STYLE),
                "{retired}"
            );
        }
        drop(std::fs::remove_file(&path));
    }

    /// `auto` left the schema with the tier gate, but a keyfile written before
    /// that still holds it; it must read as no choice like any other value
    /// the schema does not know.
    #[test]
    fn a_streaming_mode_outside_the_schema_is_no_choice() {
        let path =
            std::env::temp_dir().join(format!("myna-streaming-mode-{}.ini", std::process::id()));
        for retired in ["auto", "supersonic"] {
            std::fs::write(&path, format!("[dictation]\nstreaming-mode='{retired}'\n")).unwrap();
            assert_eq!(
                Settings::from_store(&store_on(&path)).streaming_mode,
                None,
                "{retired}"
            );
        }
        drop(std::fs::remove_file(&path));
    }

    /// `Store::open` must answer `None` rather than aborting when the schema is
    /// absent - `gio::Settings::new` on an unknown id kills the process, and a
    /// daemon that starts before the desktop cannot afford that.
    #[test]
    fn a_missing_schema_is_none_not_an_abort() {
        let empty = std::env::temp_dir().join(format!("myna-empty-schemas-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        // An empty directory has no compiled schemas at all, so it cannot be a
        // source; either way the answer must be "no schema", never a crash.
        let source = gio::SettingsSchemaSource::from_directory(&empty, None, true);
        assert!(source.is_err() || source.unwrap().lookup(SCHEMA_ID, true).is_none());
        drop(std::fs::remove_dir_all(&empty));
    }

    /// A binary newer than the installed schema asks for keys it lacks, and
    /// `GLib` aborts on any such read. Each missing key reads its default; a key
    /// the schema has still reads the store.
    #[test]
    fn a_key_the_installed_schema_lacks_reads_the_default() {
        let schema = gio::SettingsSchemaSource::from_directory(
            std::path::Path::new(env!("MYNA_SPARSE_SCHEMA_DIR")),
            None,
            true,
        )
        .expect("compiled sparse schema (build.rs)")
        .lookup(SCHEMA_ID, true)
        .expect("the sparse schema declares SCHEMA_ID");
        let store = Store {
            settings: gio::Settings::new_full(
                &schema,
                Some(&gio::functions::memory_settings_backend_new()),
                None,
            ),
        };
        store.settings.set_string(KEY_LANGUAGE, "pt").unwrap();

        assert_eq!(
            Settings::from_store(&store),
            Settings {
                language: Some("pt".into()),
                ..Settings::default()
            }
        );
    }

    /// Compat with the last release: the keyfile v0.3.3 wrote, as the
    /// production backend lays it out, reads back key by key.
    #[test]
    fn the_keyfile_v0_3_3_wrote_still_reads() {
        let path = std::env::temp_dir().join(format!("myna-v033-{}.ini", std::process::id()));
        std::fs::write(
            &path,
            "[com/canonical/myna/dictation]\nsounds=false\nsound-set='hum'\n\
             streaming-mode='batch'\nlanguage='pt'\nhud-style='bar'\n\
             silence-timeout=uint32 45\nvocabulary=['Charles', 'Myna']\n",
        )
        .expect("write the released keyfile");
        let backend = gio::functions::keyfile_settings_backend_new(
            path.to_str().expect("utf-8 temp path"),
            "/",
            None,
        );
        let store = Store {
            settings: gio::Settings::new_full(&test_schema(), Some(&backend), None),
        };

        let read = Settings::from_store(&store);
        assert!(!read.sounds);
        assert_eq!(
            read.sound_set,
            SoundSet::from_nick("hum").expect("released nick")
        );
        assert_eq!(read.streaming_mode, Some(StreamingMode::Batch));
        assert_eq!(read.language.as_deref(), Some("pt"));
        assert_eq!(read.hud_style.as_deref(), Some("bar"));
        assert_eq!(read.silence_timeout, 45);
        assert_eq!(read.vocabulary, ["Charles", "Myna"]);
        drop(std::fs::remove_file(&path));
    }

    /// The point of the watch: a value written by *another* holder of the same
    /// store reaches a running daemon, with no restart and no polling.
    #[test]
    fn a_write_by_another_holder_reaches_the_watcher() {
        let path = std::env::temp_dir().join(format!("myna-watch-{}.ini", std::process::id()));
        drop(std::fs::remove_file(&path));
        let (tx, rx) = std::sync::mpsc::channel();
        let watch = watch_with(
            {
                let path = path.clone();
                move || Some(store_on(&path))
            },
            move |settings| {
                drop(tx.send(settings));
            },
        )
        .expect("the test schema is always installed");

        set_mode(&store_on(&path), StreamingMode::Batch);
        let seen = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the change is delivered");
        assert_eq!(seen.streaming_mode, Some(StreamingMode::Batch));

        // Dropping the handle ends the subscription (and joins the thread,
        // which is what would hang here if `quit` had raced `run`).
        drop(watch);
        set_mode(&store_on(&path), StreamingMode::Streaming);
        assert!(
            rx.recv_timeout(Duration::from_millis(250)).is_err(),
            "a dropped watch must stop delivering"
        );
        drop(std::fs::remove_file(&path));
    }

    /// No schema is not a failure, it is "nothing to watch" - and the caller
    /// has to hear that rather than block on a thread that already gave up.
    #[test]
    fn without_a_store_there_is_no_watch() {
        assert!(watch_with(|| None, |_| unreachable!()).is_none());
    }

    /// Graphs round-trip through the store with steps of any task, and an
    /// unset store reads as the ready-made setups, As spoken active.
    #[test]
    fn graphs_round_trip_through_the_store() {
        use myna_graphs::graphs::{Graph, GraphStep};
        let store = test_store();
        assert_eq!(Settings::from_store(&store).processing, Graphs::shipped());
        let processing = Graphs {
            graphs: vec![Graph::new(
                "c1",
                "Mine",
                vec![
                    GraphStep::new("text.from-the-future").with("knob", "11"),
                    GraphStep {
                        on: false,
                        ..GraphStep::new("text.translate").with("to", "de")
                    },
                ],
            )],
            active: Some("c1".into()),
        };
        crate::graphs::write(&processing, &store.settings).unwrap();
        assert_eq!(Settings::from_store(&store).processing, processing);
    }

    #[test]
    fn versioned_setups_migrate_without_writing_and_reject_newer_documents() {
        use myna_graphs::{graph_store, graphs::Graph};
        let store = test_store();
        let saved = Graphs {
            graphs: vec![Graph::new("mine", "Mine", vec![])],
            active: Some("mine".into()),
        };
        store
            .settings
            .set_string("graphs", &saved.to_json())
            .unwrap();
        store
            .settings
            .set_string("active-dictation-graph", "mine")
            .unwrap();
        assert_eq!(Settings::from_store(&store).processing, saved);
        assert_eq!(store.settings.string("graphs"), saved.to_json());
        crate::graphs::activate_in(&store.settings, Some("mine")).unwrap();
        let current = graph_store::to_json(
            &saved
                .graphs
                .iter()
                .map(graph_store::StoredGraph::from_graph)
                .collect::<Vec<_>>(),
        );
        assert_eq!(store.settings.string("graphs"), current);
        assert_eq!(Settings::from_store(&store).processing, saved);
        crate::graphs::write(&saved, &store.settings).unwrap();
        assert_eq!(store.settings.string("graphs"), current);
        let formatted = format!("\n{current}\n");
        store.settings.set_string("graphs", &formatted).unwrap();
        crate::graphs::activate_in(&store.settings, Some("mine")).unwrap();
        assert_eq!(store.settings.string("graphs"), formatted);
        assert_eq!(Settings::from_store(&store).processing, saved);
        store
            .settings
            .set_string("graphs", r#"{"version":2}"#)
            .unwrap();
        assert_eq!(
            Settings::from_store(&store).processing.graphs,
            Graphs::shipped().graphs
        );
        crate::graphs::activate_in(&store.settings, None).unwrap();
        assert!(matches!(
            graph_store::parse(&store.settings.string("graphs")),
            graph_store::ReadOutcome::Current(_)
        ));
        store
            .settings
            .set_string("active-dictation-graph", "mine")
            .unwrap();

        let newer = r#"{"version":99,"graphs":[{"id":"mine","future":true}]}"#;
        store.settings.set_string("graphs", newer).unwrap();
        assert_eq!(crate::graphs::newer_version(&store.settings), Some(99));
        assert_eq!(Settings::from_store(&store).processing, Graphs::default());
        assert!(crate::graphs::write(&saved, &store.settings).is_err());
        assert!(crate::graphs::activate_in(&store.settings, Some("mine")).is_err());
        assert!(crate::graphs::activate_in(&store.settings, None).is_err());
        assert_eq!(store.settings.string("graphs"), newer);
        assert_eq!(store.settings.string("active-dictation-graph"), "mine");
    }

    /// One setup this Myna cannot show costs neither itself nor the others.
    #[test]
    fn a_setup_of_an_unknown_shape_is_left_out_and_kept() {
        use myna_graphs::graph_store::{self, ReadOutcome, StoredGraph};
        use myna_graphs::graphs::Graph;
        let store = test_store();
        let mine = Graph::new("mine", "Mine", vec![]);
        let mut odd = StoredGraph::from_graph(&Graph::new("odd", "Odd", vec![]));
        odd.nodes[1].id = "renamed".into();
        odd.links[0].to = "renamed".into();
        assert_eq!(odd.to_graph(), None);
        let stored = || {
            let outcome = graph_store::parse(&store.settings.string("graphs"));
            let ReadOutcome::Current(graphs) = outcome else {
                panic!("{outcome:?}");
            };
            graphs
        };
        let document = graph_store::to_json(&[odd.clone(), StoredGraph::from_graph(&mine)]);
        store.settings.set_string("graphs", &document).unwrap();

        let mut read = crate::graphs::read(&store.settings);
        assert_eq!(read.graphs, std::slice::from_ref(&mine));
        read.graphs[0].name = "Renamed".into();
        crate::graphs::write(&read, &store.settings).unwrap();
        assert_eq!(
            stored(),
            [StoredGraph::from_graph(&read.graphs[0]), odd.clone()]
        );

        let replacement = Graph::new("odd", "Plain", vec![]);
        read.graphs = vec![replacement.clone()];
        crate::graphs::write(&read, &store.settings).unwrap();
        assert_eq!(stored(), [StoredGraph::from_graph(&replacement)]);
    }

    /// Only a saved graph, or none, can be made active; an id that dangles
    /// reads as none.
    #[test]
    fn only_a_saved_graph_can_be_active() {
        use crate::graphs::activate_in;
        use myna_graphs::graphs::Graph;
        let store = test_store();
        let saved = Graphs {
            graphs: vec![Graph::new("c1", "A", vec![])],
            active: None,
        };
        crate::graphs::write(&saved, &store.settings).unwrap();
        assert!(activate_in(&store.settings, Some("nope")).is_err());
        activate_in(&store.settings, Some("c1")).unwrap();
        assert_eq!(
            Settings::from_store(&store).processing.active.as_deref(),
            Some("c1")
        );
        activate_in(&store.settings, None).unwrap();
        assert_eq!(Settings::from_store(&store).processing.active, None);
        store
            .settings
            .set_string(myna_graphs::graphs::KEY_ACTIVE_DICTATION_GRAPH, "gone")
            .unwrap();
        assert_eq!(Settings::from_store(&store).processing.active(), None);
    }

    /// No captions graph runs until its id is stored: a fresh store, and a
    /// store written by a build that never had the key, read as none.
    #[test]
    fn no_captions_graph_is_enabled_until_one_is_stored() {
        let store = test_store();
        assert_eq!(
            Settings::from_store(&store).enabled_captions,
            <[String; 0]>::default()
        );
        store
            .settings
            .set_strv(myna_graphs::graphs::KEY_ENABLED_CAPTIONS, ["talk", "radio"])
            .unwrap();
        assert_eq!(
            Settings::from_store(&store).enabled_captions,
            ["talk", "radio"]
        );
    }

    /// Turning captions off from their window unlists that setup and no
    /// other, the same stored switch Settings shows.
    #[test]
    fn turning_one_captions_setup_off_leaves_the_others_on() {
        let store = test_store();
        store
            .settings
            .set_strv(myna_graphs::graphs::KEY_ENABLED_CAPTIONS, ["talk", "radio"])
            .unwrap();
        crate::graphs::turn_off_captions_in(&store.settings, "talk").unwrap();
        assert_eq!(Settings::from_store(&store).enabled_captions, ["radio"]);
        crate::graphs::turn_off_captions_in(&store.settings, "talk").unwrap();
        assert_eq!(Settings::from_store(&store).enabled_captions, ["radio"]);
    }

    /// The captions' look is what the user stored, part by part: a value
    /// equal to the schema default still counts, a reset puts the built-in
    /// look back, and a part that cannot be read is none.
    #[test]
    fn the_captions_look_is_only_what_the_user_stored() {
        use crate::captions_look::{KEY_FADE, KEY_FONT, KEY_OPACITY, KEY_TINT, Look, Rgb};
        let store = test_store();
        assert_eq!(Settings::from_store(&store).captions_look, Look::default());
        store.settings.set_int(KEY_OPACITY, 100).unwrap();
        store.settings.set_string(KEY_TINT, "#2f2f2f").unwrap();
        store.settings.set_boolean(KEY_FADE, true).unwrap();
        store
            .settings
            .set_string(KEY_FONT, "Serif Italic 30")
            .unwrap();
        assert_eq!(
            Settings::from_store(&store).captions_look,
            Look {
                font: Some("Serif Italic 30".into()),
                opacity: Some(100),
                tint: Some(Rgb(0x2f, 0x2f, 0x2f)),
                fade: Some(true),
            }
        );
        store.settings.set_string(KEY_TINT, "teal").unwrap();
        assert_eq!(Settings::from_store(&store).captions_look.tint, None);
        for key in [KEY_FONT, KEY_OPACITY, KEY_TINT, KEY_FADE] {
            store.settings.reset(key);
        }
        assert_eq!(Settings::from_store(&store).captions_look, Look::default());
    }

    /// Audio is saved only while switched on, and only to a folder the portal
    /// shares; the scrollback has a limit whatever is stored.
    #[test]
    fn the_captions_audio_folder_and_scrollback_are_read_as_stored() {
        use crate::captions_audio::{KEY_FOLDER, KEY_SAVE};
        use crate::captions_scrollback::{DEFAULT, KEY, MOST};
        use gio::glib::variant::ToVariant;
        let store = test_store();
        let audio = || Settings::from_store(&store).captions_audio;
        assert_eq!(audio(), None);
        store.settings.set_boolean(KEY_SAVE, true).unwrap();
        assert_eq!(audio(), None, "no folder was ever chosen");
        let folder = |grant: &str| {
            let pair = ("/home/me/Audio", grant).to_variant();
            store.settings.set_value(KEY_FOLDER, &pair).unwrap();
        };
        folder("");
        assert_eq!(audio(), None, "nor shared");
        folder("/run/user/1/doc/ab/Audio");
        assert_eq!(audio(), Some("/run/user/1/doc/ab/Audio".into()));
        store.settings.set_boolean(KEY_SAVE, false).unwrap();
        assert_eq!(audio(), None);

        let kept = || Settings::from_store(&store).captions_scrollback;
        assert_eq!(kept(), DEFAULT);
        store.settings.set_int(KEY, 0).unwrap();
        assert_eq!(kept(), 0);
        store.settings.set_int(KEY, 500_000).unwrap();
        assert_eq!(kept(), MOST);
    }

    /// A graph naming no model runs on the one stored; empty is none.
    #[test]
    fn myna_speech_model_reads_as_stored_and_empty_as_none() {
        let store = test_store();
        assert_eq!(Settings::from_store(&store).speech_model, None);
        store
            .settings
            .set_string(myna_graphs::graphs::KEY_SPEECH_MODEL, "myna-parakeet")
            .unwrap();
        assert_eq!(
            Settings::from_store(&store).speech_model.as_deref(),
            Some("myna-parakeet")
        );
    }

    /// Settings stores Myna's model where the daemon reads it.
    #[test]
    fn myna_s_model_is_stored_where_it_is_read() {
        let store = test_store();
        assert_eq!(crate::graphs::speech_model_in(&store.settings), None);
        crate::graphs::set_speech_model_in(&store.settings, "myna-whisper").unwrap();
        assert_eq!(
            crate::graphs::speech_model_in(&store.settings).as_deref(),
            Some("myna-whisper")
        );
        assert_eq!(
            Settings::from_store(&store).speech_model.as_deref(),
            Some("myna-whisper")
        );
        crate::graphs::set_speech_model_in(&store.settings, "").unwrap();
        assert_eq!(crate::graphs::speech_model_in(&store.settings), None);
    }
}
