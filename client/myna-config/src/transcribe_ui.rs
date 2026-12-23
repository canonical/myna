//! Transcribing a file from the Settings window: a file dropped anywhere on
//! it, or sent to it by the file manager's Open With, is decoded here (this
//! process is not confined; `GStreamer` does it) and handed to the daemon as
//! PCM on a pipe. The dialog shows the progress and where the text went.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gettextrs::gettext;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_core::activity::{Activity, Announcement, Kind};
use myna_graphs::graphs::OUTPUT_DIR;

use myna_control::transcribe::{self, FileResult};

const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";

thread_local! {
    static PENDING: RefCell<Vec<(gio::File, Option<String>)>> = const { RefCell::new(Vec::new()) };
    static CURRENT: RefCell<Option<Rc<Transcriber>>> = const { RefCell::new(None) };
}

/// Files the file manager sent before the window could take them.
pub(crate) fn open(files: &[gio::File]) {
    open_for(files, None);
}

/// Like `open`, through the setup `setup` when given, else the usual choice.
pub(crate) fn open_for(files: &[gio::File], setup: Option<&str>) {
    PENDING.with(|p| {
        p.borrow_mut()
            .extend(files.iter().map(|f| (f.clone(), setup.map(str::to_owned))));
    });
    if let Some(transcriber) = CURRENT.with(|c| c.borrow().clone()) {
        transcriber.take_pending();
    }
}

/// Ask for audio or video files and transcribe them as a drop would.
pub(crate) fn choose(from: &gtk::Widget) {
    choose_for(from, None);
}

/// Like `choose`, through the setup `setup` when given.
pub(crate) fn choose_for(from: &gtk::Widget, setup: Option<&str>) {
    let setup = setup.map(str::to_owned);
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&gettext("Audio and video")));
    filter.add_mime_type("audio/*");
    filter.add_mime_type("video/*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title(gettext("Choose Audio or Video"))
        .filters(&filters)
        .build();
    let window = from.root().and_downcast::<gtk::Window>();
    dialog.open_multiple(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
        // A dismissed dialog is an error that says nothing.
        if let Ok(files) = chosen {
            let files: Vec<gio::File> = files.iter::<gio::File>().flatten().collect();
            open_for(&files, setup.as_deref());
        }
    });
}

/// Make `window` take dropped files, and the ones sent to the application.
pub(crate) fn install(
    window: &adw::ApplicationWindow,
    overlay: &adw::ToastOverlay,
    store: Option<gio::Settings>,
) -> Rc<Transcriber> {
    let transcriber = Rc::new(Transcriber {
        window: window.clone(),
        overlay: overlay.clone(),
        store,
        queue: RefCell::default(),
        busy: Cell::new(false),
    });
    accept_drops(window, {
        let transcriber = Rc::clone(&transcriber);
        move |files| transcriber.submit(files)
    });
    CURRENT.with(|c| *c.borrow_mut() = Some(Rc::clone(&transcriber)));
    transcriber.take_pending();
    transcriber
}

/// A drop target on `widget` for files, of one or many.
pub(crate) fn accept_drops(
    widget: &impl IsA<gtk::Widget>,
    dropped: impl Fn(Vec<gio::File>) + 'static,
) {
    let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
    target.set_types(&[gdk::FileList::static_type(), gio::File::static_type()]);
    target.connect_drop(move |_, value, _, _| {
        let files: Vec<gio::File> = match value.get::<gdk::FileList>() {
            Ok(list) => list.files(),
            _ => match value.get::<gio::File>() {
                Ok(file) => {
                    vec![file]
                }
                _ => {
                    return false;
                }
            },
        };
        dropped(files);
        true
    });
    widget.add_controller(target);
}

pub(crate) struct Transcriber {
    window: adw::ApplicationWindow,
    overlay: adw::ToastOverlay,
    store: Option<gio::Settings>,
    queue: RefCell<VecDeque<(gio::File, Option<String>)>>,
    busy: Cell<bool>,
}

impl Transcriber {
    fn take_pending(self: &Rc<Self>) {
        let files = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
        if !files.is_empty() {
            self.window.present();
            self.submit_for(files);
        }
    }

    /// Queue `files`; those that are not audio or video are refused, said once.
    pub(crate) fn submit(self: &Rc<Self>, files: Vec<gio::File>) {
        self.submit_for(files.into_iter().map(|f| (f, None)).collect());
    }

    fn submit_for(self: &Rc<Self>, files: Vec<(gio::File, Option<String>)>) {
        let this = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            let mut refused = 0;
            for (file, setup) in files {
                if is_media(&file).await {
                    this.queue.borrow_mut().push_back((file, setup));
                } else {
                    refused += 1;
                }
            }
            if refused > 0 {
                this.overlay.add_toast(crate::ui::error_toast(&gettext(
                    "Myna can only transcribe audio and video files.",
                )));
            }
            this.next();
        });
    }

    fn next(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some((file, setup)) = self.queue.borrow_mut().pop_front() else {
            return;
        };
        self.busy.set(true);
        let this = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            Job::run(&this.window, &file, setup, this.store.as_ref()).await;
            this.busy.set(false);
            this.next();
        });
    }
}

async fn is_media(file: &gio::File) -> bool {
    let info = file
        .query_info_future(
            "standard::content-type",
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
        .await;
    info.ok()
        .and_then(|info| info.content_type())
        .is_some_and(|content_type| transcribe::accepts(&content_type))
}

/// The folder the text is saved in, and what is in it.
fn output_dir() -> std::path::PathBuf {
    let home = glib::home_dir();
    home.join(OUTPUT_DIR)
}

struct Job;

impl Job {
    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
    )]
    async fn run(
        window: &adw::ApplicationWindow,
        file: &gio::File,
        chosen: Option<String>,
        store: Option<&gio::Settings>,
    ) {
        let name = file
            .basename()
            .map(|b| b.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dialog = adw::Dialog::builder()
            .title(gettext("Transcribing"))
            .content_width(420)
            .can_close(false)
            .build();
        let heading = gtk::Label::builder()
            .label(&name)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let status = gtk::Label::builder()
            .label(gettext("Reading the file…"))
            .wrap(true)
            .xalign(0.0)
            .build();
        let speakers_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .visible(false)
            .build();
        let bar = gtk::ProgressBar::new();
        let cancel = gtk::Button::builder()
            .label(gettext("Stop"))
            .halign(gtk::Align::End)
            .build();
        let open_text = gtk::Button::builder()
            .label(gettext("Open"))
            .css_classes(["suggested-action"])
            .visible(false)
            .build();
        let open_folder = gtk::Button::builder()
            .label(gettext("Show in Files"))
            .visible(false)
            .build();
        let close = gtk::Button::builder()
            .label(gettext("Close"))
            .visible(false)
            .build();
        let buttons = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::End)
            .build();
        arrange(&buttons, &[&cancel, &open_folder, &open_text, &close]);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        for w in [
            heading.upcast_ref::<gtk::Widget>(),
            status.upcast_ref(),
            bar.upcast_ref(),
            speakers_box.upcast_ref(),
            buttons.upcast_ref(),
        ] {
            content.append(w);
        }
        dialog.set_child(Some(&content));
        dialog.set_default_widget(Some(&cancel));
        dialog.present(Some(window));

        let stop = Rc::new(Cell::new(false));
        dialog.add_controller(escape_controller());
        // A step the daemon is waiting on: Stop then skips it, as Escape
        // does, and the file goes on. Escape twice cancels the file.
        let waiting: Rc<RefCell<Option<Activity>>> = Rc::default();
        let skip = Rc::new(Cell::new(false));
        cancel.connect_clicked({
            let (stop, skip, waiting) = (Rc::clone(&stop), Rc::clone(&skip), Rc::clone(&waiting));
            let status = status.clone();
            move |b| {
                if waiting.borrow().as_ref().is_some_and(|a| a.skippable) {
                    skip.set(true);
                    return;
                }
                stop.set(true);
                b.set_sensitive(false);
                status.set_label(&gettext("Stopping…"));
            }
        });
        let pulsing = Rc::new(Cell::new(true));
        let pulse = glib::timeout_add_local(Duration::from_millis(250), {
            let (bar, status, waiting, pulsing) = (
                bar.clone(),
                status.clone(),
                Rc::clone(&waiting),
                Rc::clone(&pulsing),
            );
            move || {
                if pulsing.get() || bar.fraction() == 0.0 {
                    bar.pulse();
                }
                if let Some(line) = waiting.borrow().as_ref().and_then(step_line) {
                    status.set_label(&line);
                }
                glib::ControlFlow::Continue
            }
        });
        // What the daemon is doing, and what a screen reader is to be told:
        // the dialog speaks for its own file, asked of the dialog (a label
        // emits nothing).
        let watch = {
            let (waiting, dialog) = (Rc::clone(&waiting), dialog.clone());
            Rc::new(
                move |activity: Option<Activity>, said: Option<Announcement>| {
                    *waiting.borrow_mut() = activity;
                    if let Some(said) = said.filter(|said| said.file) {
                        dialog.announce(&said.text, gtk::AccessibleAnnouncementPriority::Medium);
                    }
                },
            )
        };

        let setup = chosen.or_else(|| {
            store
                .map(myna_settings::graphs::read)
                .and_then(|g| transcribe::setup_for(&g).map(|g| g.id.clone()))
        });
        let progress = {
            let (bar, status, stop, pulsing) = (
                bar.clone(),
                status.clone(),
                Rc::clone(&stop),
                Rc::clone(&pulsing),
            );
            move |fraction: f64, seconds: Option<f64>| {
                pulsing.set(seconds.is_none());
                show_progress(&bar, &status, stop.get(), fraction, seconds);
            }
        };
        let outcome = match setup {
            Some(setup) => {
                let watch_dyn = Rc::clone(&watch);
                transcribe_file(file, &name, &setup, &stop, &skip, &progress, watch_dyn).await
            }
            None => Err(gettext("There is no setup to run the file through.")),
        };
        pulse.remove();
        cancel.set_visible(false);
        close.set_visible(true);
        dialog.set_can_close(true);
        let done = Rc::new(Cell::new(false));
        settle(
            outcome,
            &bar,
            &status,
            &speakers_box,
            &open_text,
            &open_folder,
        );
        dialog.set_default_widget(Some(&close));
        // Not the selectable line: focus there shows a stray caret.
        if !open_text.grab_focus() {
            close.grab_focus();
        }
        let closed = Rc::new(Cell::new(false));
        close.connect_clicked({
            let dialog = dialog.clone();
            move |_| {
                done.set(true);
                dialog.force_close();
            }
        });
        dialog.connect_closed({
            let closed = Rc::clone(&closed);
            move |_| closed.set(true)
        });
        while !closed.get() {
            glib::timeout_future(Duration::from_millis(100)).await;
        }
    }
}

/// What the dialog says once the job is over, whatever came of it: the
/// status line always changes, so nothing is left on "Stopping…".
fn settle(
    outcome: Result<FileResult, String>,
    bar: &gtk::ProgressBar,
    status: &gtk::Label,
    speakers_box: &gtk::Box,
    open_text: &gtk::Button,
    open_folder: &gtk::Button,
) {
    // Where the text went, or what went wrong, can be copied.
    status.set_selectable(true);
    match outcome {
        Ok(result) if result.ok => {
            bar.set_fraction(1.0);
            status.set_label(&result.said());
            if let Some(transcript) = result.speakers.as_ref().filter(|t| t.speakers.len() >= 2) {
                populate_speaker_renames(
                    speakers_box,
                    transcript.clone(),
                    result.files(),
                    result.copied,
                );
            }
            // The text is open only where a file was written.
            if let Some(first) = result.files().first() {
                open_text.set_visible(true);
                open_folder.set_visible(true);
                let uri = gio::File::for_path(first).uri();
                open_text.connect_clicked(move |_| {
                    let _ignored =
                        gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
                });
                let folder = gio::File::for_path(
                    Path::new(first).parent().unwrap_or_else(|| Path::new("/")),
                )
                .uri();
                open_folder.connect_clicked(move |_| {
                    let _ignored = gio::AppInfo::launch_default_for_uri(
                        &folder,
                        None::<&gio::AppLaunchContext>,
                    );
                });
            }
        }
        Ok(result) => {
            bar.set_visible(false);
            status.set_label(&result.said());
        }
        Err(message) => {
            bar.set_visible(false);
            status.set_label(&message);
        }
    }
}

/// Populate the instant speaker-rename rows in the Transcribe result dialog:
/// one row per speaker (`Speaker 1..N`) with a short sample of their first
/// words and an entry field that immediately rewrites the saved `.txt` and
/// updates the clipboard. Never overwrites a file edited externally.
#[expect(
    clippy::needless_pass_by_value,
    reason = "clones transcript into SpeakerRenameState while iterating its speakers"
)]
fn populate_speaker_renames(
    container: &gtk::Box,
    transcript: myna_core::diarization::SpeakerTranscript,
    files: Vec<String>,
    copied: bool,
) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
    let state = Rc::new(RefCell::new(transcribe::SpeakerRenameState::new(
        transcript.clone(),
        files,
    )));
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Speakers"))
        .description(gettext("Rename speakers to update the saved transcript"))
        .build();
    let notice = gtk::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .css_classes(["warning", "caption"])
        .visible(false)
        .build();

    for speaker in &transcript.speakers {
        let entry = adw::EntryRow::builder()
            .title(&speaker.default_label)
            .use_markup(false)
            .build();
        entry.set_widget_name(&format!("speaker-rename-{}", speaker.id));
        if speaker.sample.is_empty() {
            group.add(&entry);
        } else {
            let sample = gtk::Label::builder()
                .label(format!("“{}”", speaker.sample))
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .margin_start(12)
                .margin_end(12)
                .margin_bottom(6)
                .build();
            let row_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .build();
            row_box.append(&entry);
            row_box.append(&sample);
            group.add(&row_box);
        }

        let speaker_id = speaker.id;
        let state_ref = Rc::clone(&state);
        let notice_ref = notice.clone();
        entry.connect_changed(move |row| {
            let new_name = row.text().to_string();
            let outcome = state_ref.borrow_mut().apply_rename(speaker_id, new_name);
            let rendered = match outcome {
                transcribe::RenameOutcome::Applied { rendered } => {
                    notice_ref.set_visible(false);
                    rendered
                }
                transcribe::RenameOutcome::EditedExternally {
                    rendered,
                    skipped_paths,
                } => {
                    let names = skipped_paths
                        .iter()
                        .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    notice_ref.set_label(
                        &gettext("Not overwritten because {files} was edited since saving.")
                            .replace("{files}", &names),
                    );
                    notice_ref.set_visible(true);
                    rendered
                }
                transcribe::RenameOutcome::WriteError { rendered, message } => {
                    notice_ref.set_label(&message);
                    notice_ref.set_visible(true);
                    rendered
                }
            };
            if copied {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&rendered);
                }
            }
        });
    }

    container.append(&group);
    container.append(&notice);
    container.set_visible(true);
}

const LATE_CONNECT_TRIES: u32 = 5;
const LATE_CONNECT_PAUSE: Duration = Duration::from_millis(1500);

/// Put the dialog's buttons in `row`: side by side, or at large text one
/// above the other, each as wide as the dialog with its words wrapping, so
/// that none runs past a narrow window.
fn arrange(row: &gtk::Box, buttons: &[&gtk::Button]) {
    let large = gtk::Settings::default()
        .is_some_and(|s| myna_control::graphs_view::large_text(s.gtk_xft_dpi()));
    if large {
        row.set_orientation(gtk::Orientation::Vertical);
        row.set_halign(gtk::Align::Fill);
    }
    for b in buttons {
        if large {
            b.set_halign(gtk::Align::Fill);
            crate::kind_tabs::wrap_label(b);
        }
        row.append(*b);
    }
}

/// The length of the media at `uri` in seconds, none when it is not media.
async fn duration(uri: &str) -> Option<f64> {
    let uri = uri.to_owned();
    gio::spawn_blocking(move || myna_audio::media::probe_duration(&uri))
        .await
        .ok()
        .flatten()
}

/// Decode `file` into the daemon's pipe and wait for its result.
async fn transcribe_file(
    file: &gio::File,
    name: &str,
    setup: &str,
    stop: &Rc<Cell<bool>>,
    skip: &Rc<Cell<bool>>,
    progress: &impl Fn(f64, Option<f64>),
    watch: Rc<dyn Fn(Option<Activity>, Option<Announcement>)>,
) -> Result<FileResult, String> {
    let unreadable = || gettext("Myna cannot read this file.");
    let uri = file.uri();
    let seconds = duration(&uri).await.ok_or_else(unreadable)?;

    let text = transcribe::text_name(name, |candidate| output_dir().join(candidate).exists());
    // A confined daemon gets the portal's path to the text file Settings
    // makes, so no folder needs a plug.
    std::fs::create_dir_all(output_dir()).map_err(|e| e.to_string())?;
    let path = output_dir().join(&text);
    let daemon = myna_control::daemon_packaging::read().await;
    let grant = myna_control::file_grant::grant(&daemon, &path, true)
        .await
        .map_err(|e| discarded(&path, e.to_string()))?;
    let (path, grant) = (
        path.to_string_lossy().into_owned(),
        grant.to_string_lossy().into_owned(),
    );
    let connection = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(|e| discarded(Path::new(&path), e.to_string()))?;
    let proxy = gio::DBusProxy::new_future(
        &connection,
        gio::DBusProxyFlags::DO_NOT_AUTO_START,
        None,
        Some(DICTATION_BUS),
        DICTATION_PATH,
        DICTATION_BUS,
    )
    .await
    .map_err(|e| {
        discarded(
            Path::new(&path),
            gettext(transcribe::refusal(&e.to_string())),
        )
    })?;

    let read_property = |proxy: &gio::DBusProxy, name: &str| {
        proxy
            .cached_property(name)
            .and_then(|v| v.str().map(str::to_owned))
            .unwrap_or_default()
    };
    // Said before this file started is old news.
    let last_seen =
        Cell::new(Announcement::parse(&read_property(&proxy, "Announcement")).map(|a| a.seq));
    proxy.connect_local("g-properties-changed", false, {
        let watch = Rc::clone(&watch);
        move |args| {
            let proxy = args.first()?.get::<gio::DBusProxy>().ok()?;
            let activity = Activity::parse(&read_property(&proxy, "Activity"));
            let said = Announcement::parse(&read_property(&proxy, "Announcement"))
                .filter(|a| last_seen.get() != Some(a.seq));
            last_seen.set(said.as_ref().map(|a| a.seq).or(last_seen.get()));
            watch(activity, said);
            None
        }
    });

    // Only a result published after the job was handed over is its own.
    let published = Arc::new(Mutex::new(None::<String>));
    let subscription = connection.subscribe_to_signal(
        Some(DICTATION_BUS),
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        Some(DICTATION_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        {
            let published = Arc::clone(&published);
            move |signal| {
                if let Some(json) = transcribe::published_result(signal.parameters) {
                    *published
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(json);
                }
            }
        },
    );
    let outcome = retrying(LATE_CONNECT_TRIES, LATE_CONNECT_PAUSE, || {
        *published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        hand_over(
            &connection,
            &proxy,
            &uri,
            seconds,
            &grant,
            setup,
            stop,
            skip,
            progress,
            &published,
        )
    })
    .await;
    drop(subscription);
    let outcome = outcome.map(|result| transcribe::at_path(result, &grant, &path));
    // A job that wrote nothing leaves no empty text behind.
    let wrote = matches!(&outcome, Ok(result) if result.ok && result.files().contains(&path));
    if !wrote && std::fs::metadata(&path).is_ok_and(|m| m.len() == 0) {
        drop(std::fs::remove_file(&path));
    }
    outcome
}

/// `message`, after taking away the empty text a job that failed before it
/// began would leave in the person's folder.
fn discarded(path: &Path, message: String) -> String {
    if std::fs::metadata(path).is_ok_and(|m| m.len() == 0) {
        drop(std::fs::remove_file(path));
    }
    message
}

/// Run `attempt` again, `pause` apart, while the daemon says a model was
/// connected after it started, up to `tries` times in all.
async fn retrying<F: Future<Output = Result<FileResult, String>>>(
    tries: u32,
    pause: Duration,
    mut attempt: impl FnMut() -> F,
) -> Result<FileResult, String> {
    let mut outcome = Err(String::new());
    for n in 0..tries {
        if n > 0 {
            glib::timeout_future(pause).await;
        }
        outcome = attempt().await;
        match &outcome {
            Ok(result) if transcribe::is_late_connect(result) => {}
            _ => break,
        }
    }
    outcome
}

/// Hand the file to the daemon once and wait for its result.
#[expect(
    clippy::too_many_arguments,
    reason = "internal transcription handoff taking UI state handles explicitly"
)]
async fn hand_over(
    connection: &gio::DBusConnection,
    proxy: &gio::DBusProxy,
    uri: &glib::GString,
    seconds: f64,
    text: &str,
    setup: &str,
    stop: &Rc<Cell<bool>>,
    skip: &Rc<Cell<bool>>,
    progress: &impl Fn(f64, Option<f64>),
    published: &Arc<Mutex<Option<String>>>,
) -> Result<FileResult, String> {
    let unreadable = || gettext("Myna cannot read this file.");
    let (read, write) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    {
        // The list holds a copy of the read end: it goes with `read` once
        // sent, so a daemon that lets go of the pipe ends our writes.
        let read: OwnedFd = read.into();
        let fds = gio::UnixFDList::new();
        let index = fds.append(&read).map_err(|e| e.to_string())?;
        let args = (setup, text, glib::variant::Handle(index)).to_variant();
        connection
            .call_with_unix_fd_list_future(
                Some(DICTATION_BUS),
                DICTATION_PATH,
                DICTATION_BUS,
                "TranscribeFile",
                Some(&args),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                10_000,
                Some(&fds),
            )
            .await
            .map_err(|e| gettext(transcribe::refusal(&e.to_string())))?;
    }

    let result_json = || {
        published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default()
    };
    // Feed the daemon as it takes the audio.
    let mut decoder = myna_audio::media::Decoder::open(uri).map_err(|err| {
        glib::g_warning!(
            crate::LOG_DOMAIN,
            "failed to launch GStreamer decoder: {err}"
        );
        gettext("Myna cannot decode audio here: GStreamer is missing.")
    })?;
    let source = gio::UnixInputStream::take_fd(decoder.take_pipe().ok_or_else(unreadable)?);
    let sink = gio::UnixOutputStream::take_fd(OwnedFd::from(write));
    let fed = feed(
        source.upcast_ref(),
        sink.upcast_ref(),
        || stop.get(),
        || transcribe::result_for(&result_json(), text).is_some(),
        |sent| progress(transcribe::fraction(sent, seconds), Some(seconds)),
    )
    .await;
    decoder.stop();
    if stop.get() {
        // Before the pipe closes: closing it ends the audio, and the daemon
        // must know by then that the backend is to finish what it holds
        // and not recognise the half minute queued behind it.
        let _ignored = proxy
            .call_future("StopFile", None, gio::DBusCallFlags::NO_AUTO_START, 5_000)
            .await;
    }
    shut(sink).await;
    // A daemon that ended the job early has said why, whatever the feed hit.
    if let Some(result) = transcribe::result_for(&result_json(), text) {
        return Ok(result);
    }
    if fed? == Fed::Nothing && !stop.get() {
        return Err(unreadable());
    }
    progress(1.0, None);

    // The daemon finishes the text, then says how it went.
    await_result(
        text,
        result_json,
        || skip.take(),
        || async {
            let _ignored = proxy
                .call_future("SkipStep", None, gio::DBusCallFlags::NO_AUTO_START, 5_000)
                .await;
        },
        || stop.get(),
        || async {
            let _ignored = proxy
                .call_future("StopFile", None, gio::DBusCallFlags::NO_AUTO_START, 5_000)
                .await;
        },
        || proxy.name_owner().is_none(),
    )
    .await
}

/// The bar and the line under it for `fraction` of the file; once Stop was
/// pressed the line keeps saying so.
fn show_progress(
    bar: &gtk::ProgressBar,
    status: &gtk::Label,
    stopping: bool,
    fraction: f64,
    seconds: Option<f64>,
) {
    if seconds.is_some() {
        bar.set_fraction(fraction);
    } else {
        bar.pulse();
    }
    if stopping {
        return;
    }
    status.set_label(&match seconds {
        Some(total) => gettext("Sending audio {done} of {total}")
            .replace("{done}", &transcribe::clock(fraction * total))
            .replace("{total}", &transcribe::clock(total)),
        None => gettext("Transcribing…"),
    });
}

/// Close the write end, so the daemon reads the end of the audio. A write
/// given up on is cancelled at once but ends a moment later, and the
/// stream refuses to close until then.
async fn shut(sink: gio::UnixOutputStream) {
    for _ in 0..40 {
        if sink.close_future(glib::Priority::DEFAULT).await.is_ok() {
            return;
        }
        glib::timeout_future(Duration::from_millis(50)).await;
    }
}

/// How feeding the daemon ended.
#[derive(Debug, PartialEq, Eq)]
enum Fed {
    /// The decoder ran dry, or the user stopped it, having sent some audio.
    Some,
    /// Not one byte: the file has no sound the decoder could read.
    Nothing,
    /// The daemon ended the job while it was being fed.
    Ended,
}

/// Copy `source` into `sink` until it runs dry, `stopped` or `ended` turns
/// true, telling `sent` the bytes so far. A read or write that waits on a
/// stalled daemon gives way to either within a quarter second.
async fn feed(
    source: &gio::InputStream,
    sink: &gio::OutputStream,
    stopped: impl Fn() -> bool,
    ended: impl Fn() -> bool,
    sent: impl Fn(u64),
) -> Result<Fed, String> {
    let give_up = || stopped() || ended();
    let mut total: u64 = 0;
    let fed = |total| if total > 0 { Fed::Some } else { Fed::Nothing };
    loop {
        if ended() {
            return Ok(Fed::Ended);
        }
        if stopped() {
            return Ok(fed(total));
        }
        let read = source.read_bytes_future(64 * 1024, glib::Priority::DEFAULT);
        let Some(chunk) = unless(read, &give_up).await else {
            continue;
        };
        let chunk = chunk.map_err(|e| e.to_string())?;
        if chunk.is_empty() {
            return Ok(fed(total));
        }
        let len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        let write = sink.write_all_future(chunk, glib::Priority::DEFAULT);
        match unless(write, &give_up).await {
            None => continue,
            Some(Err(_)) if ended() => return Ok(Fed::Ended),
            Some(Err((_, e))) => return Err(e.to_string()),
            Some(Ok(_)) => {}
        }
        total += len;
        sent(total);
    }
}

/// `op`'s output, or None once `give_up` says so, asked every quarter
/// second. Dropping a GIO future cancels its operation.
async fn unless<T>(op: impl Future<Output = T>, give_up: &impl Fn() -> bool) -> Option<T> {
    use std::task::Poll;
    let mut op = std::pin::pin!(op);
    let tick = || glib::timeout_future(Duration::from_millis(250));
    let mut timer = tick();
    std::future::poll_fn(|cx| {
        loop {
            if let Poll::Ready(value) = op.as_mut().poll(cx) {
                return Poll::Ready(Some(value));
            }
            if timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            if give_up() {
                return Poll::Ready(None);
            }
            timer = tick();
        }
    })
    .await
}

/// Wait for the result of the file saved as `text`, or for the daemon to
/// vanish, which ends the wait with an error.
async fn await_result<F: Future<Output = ()>, G: Future<Output = ()>>(
    text: &str,
    result_json: impl Fn() -> String,
    skip_asked: impl Fn() -> bool,
    skip_step: impl Fn() -> F,
    stop_asked: impl Fn() -> bool,
    stop_file: impl Fn() -> G,
    daemon_gone: impl Fn() -> bool,
) -> Result<FileResult, String> {
    // A file sent whole before Stop leaves only this wait to say it.
    let mut stopped = false;
    loop {
        glib::timeout_future(Duration::from_millis(250)).await;
        if let Some(result) = transcribe::result_for(&result_json(), text) {
            return Ok(result);
        }
        if skip_asked() {
            skip_step().await;
        }
        if !stopped && stop_asked() {
            stopped = true;
            stop_file().await;
        }
        if daemon_gone() {
            return Err(gettext("Myna stopped before the text was saved."));
        }
    }
}

/// Escape in the dialog goes to the daemon, which tells one press (skip the
/// step) from two within a short window (cancel the file). The window has
/// the focus, so no key is grabbed; a held key is one press.
fn escape_controller() -> gtk::EventControllerKey {
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let down = Rc::new(Cell::new(false));
    controller.connect_key_pressed({
        let down = Rc::clone(&down);
        move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if !down.replace(true) {
                glib::spawn_future_local(async {
                    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
                        return;
                    };
                    let _ignored = connection
                        .call_future(
                            Some(DICTATION_BUS),
                            DICTATION_PATH,
                            DICTATION_BUS,
                            "Escape",
                            None,
                            None,
                            gio::DBusCallFlags::NO_AUTO_START,
                            5_000,
                        )
                        .await;
                });
            }
            glib::Propagation::Stop
        }
    });
    controller.connect_key_released(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            down.set(false);
        }
    });
    controller
}

/// What the dialog says of a step or output the daemon is waiting on, once
/// it has run past the daemon's threshold; the transcription has its own bar.
fn step_line(activity: &Activity) -> Option<String> {
    let now_ms = glib::real_time() / 1000;
    let waiting = matches!(activity.kind, Kind::Step | Kind::Delivering);
    (waiting && activity.shown(now_ms)).then(|| activity.line(now_ms, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_takes_a_dropped_file() {
        crate::ui::on_gtk_thread(|| {
            gtk::init().expect("display");
            adw::init().expect("libadwaita");
            let window = gtk::Window::new();
            accept_drops(&window, |_| {});
            let controllers = window.observe_controllers();
            let target = (0..controllers.n_items())
                .find_map(|i| controllers.item(i)?.downcast::<gtk::DropTarget>().ok())
                .expect("a drop target");
            let types = target.formats().map(|f| f.types()).unwrap_or_default();
            assert!(types.contains(&gdk::FileList::static_type()), "{types:?}");
            assert!(types.contains(&gio::File::static_type()), "{types:?}");
            assert!(target.actions().contains(gdk::DragAction::COPY));
        });
    }

    fn panel() -> (gtk::ProgressBar, gtk::Label, gtk::Button, gtk::Button) {
        gtk::init().expect("display");
        let status = gtk::Label::new(Some("Stopping\u{2026}"));
        (
            gtk::ProgressBar::new(),
            status,
            gtk::Button::builder().visible(false).build(),
            gtk::Button::builder().visible(false).build(),
        )
    }

    #[test]
    fn an_error_result_replaces_stopping_with_its_message() {
        crate::ui::on_gtk_thread(|| {
            let (bar, status, open_text, open_folder) = panel();
            let result = FileResult {
                name: "a.txt".into(),
                ok: false,
                message: "This setup needs myna-whisper, which is not connected.".into(),
                saved: Some(Vec::new()),
                copied: false,
                speakers: None,
            };
            let speakers_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
            settle(
                Ok(result),
                &bar,
                &status,
                &speakers_box,
                &open_text,
                &open_folder,
            );
            assert_eq!(
                status.label(),
                "This setup needs myna-whisper, which is not connected."
            );
            assert!(!bar.is_visible() && !open_text.is_visible());
            assert!(status.is_selectable() && status.is_focusable());
        });
    }

    #[test]
    fn a_copy_says_so_and_offers_no_file_to_open() {
        crate::ui::on_gtk_thread(|| {
            let (bar, status, open_text, open_folder) = panel();
            let result = FileResult {
                name: "a.txt".into(),
                ok: true,
                message: String::new(),
                saved: Some(Vec::new()),
                copied: true,
                speakers: None,
            };
            let speakers_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
            settle(
                Ok(result),
                &bar,
                &status,
                &speakers_box,
                &open_text,
                &open_folder,
            );
            assert_eq!(status.label(), "Copied to the clipboard");
            assert!(status.is_selectable());
            assert!(!open_text.is_visible() && !open_folder.is_visible());
        });
    }

    #[test]
    fn a_refusal_by_the_late_connect_is_retried_and_nothing_else_is() {
        crate::ui::on_gtk_thread(|| {
            let result = |ok, message: &str| FileResult {
                name: "a.txt".into(),
                ok,
                message: message.into(),
                saved: None,
                copied: false,
                speakers: None,
            };
            let late = "a model was connected after Dictation started";
            let run = |answers: Vec<FileResult>| {
                let calls = Cell::new(0);
                let outcome =
                    glib::MainContext::default().block_on(retrying(4, Duration::ZERO, || {
                        let answer = answers[calls.get().min(answers.len() - 1)].clone();
                        calls.set(calls.get() + 1);
                        async move { Ok(answer) }
                    }));
                (calls.get(), outcome.unwrap())
            };
            let (calls, outcome) = run(vec![
                result(false, late),
                result(false, late),
                result(true, ""),
            ]);
            assert_eq!((calls, outcome.ok), (3, true));
            let (calls, outcome) = run(vec![result(false, late)]);
            assert_eq!((calls, outcome.ok), (4, false));
            let (calls, outcome) = run(vec![result(false, "Myna is not allowed")]);
            assert_eq!(
                (calls, outcome.message.as_str()),
                (1, "Myna is not allowed")
            );
        });
    }

    #[test]
    fn large_text_stacks_the_buttons_and_wraps_their_words() {
        crate::ui::on_gtk_thread(|| {
            let settings = gtk::Settings::default().unwrap();
            let dpi = settings.gtk_xft_dpi();
            let build = || {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                let button = gtk::Button::with_label("Allow Access to Documents/Myna");
                arrange(&row, &[&button]);
                (row, button)
            };
            settings.set_gtk_xft_dpi(96 * 1024);
            let (row, button) = build();
            assert_eq!(row.orientation(), gtk::Orientation::Horizontal);
            assert!(!button.child().and_downcast::<gtk::Label>().unwrap().wraps());
            settings.set_gtk_xft_dpi(192 * 1024);
            let (row, button) = build();
            assert_eq!(row.orientation(), gtk::Orientation::Vertical);
            assert!(button.child().and_downcast::<gtk::Label>().unwrap().wraps());
            settings.set_gtk_xft_dpi(dpi);
        });
    }

    #[test]
    fn the_transcribe_dialogs_buttons_fit_a_narrow_window_at_large_text() {
        use crate::processing_ui::tests::{NARROW, NarrowWindow};
        crate::ui::on_gtk_thread(|| {
            let window = NarrowWindow::large_text();
            let labels = [
                "Stop".to_owned(),
                gettext("Allow Access to {folder}").replace("{folder}", OUTPUT_DIR),
                "Show in Files".to_owned(),
                "Open".to_owned(),
                "Close".to_owned(),
            ];
            let buttons: Vec<gtk::Button> =
                labels.iter().map(|l| gtk::Button::with_label(l)).collect();
            let row = gtk::Box::builder()
                .spacing(6)
                .halign(gtk::Align::End)
                .build();
            arrange(&row, &buttons.iter().collect::<Vec<_>>());
            // The dialog's content has 18 px of margin on each side.
            let (min, wide) = window.needs(&row, row.upcast_ref());
            assert!(min <= NARROW - 36, "the buttons need {min} px: {wide:#?}");
        });
    }

    #[test]
    fn a_failure_with_no_message_still_leaves_stopping() {
        crate::ui::on_gtk_thread(|| {
            let (bar, status, open_text, open_folder) = panel();
            let speakers_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
            settle(
                Err("boom".into()),
                &bar,
                &status,
                &speakers_box,
                &open_text,
                &open_folder,
            );
            assert_eq!(status.label(), "boom");
        });
    }

    #[test]
    fn the_wait_ends_with_an_error_when_the_daemon_vanishes() {
        crate::ui::on_gtk_thread(|| {
            let outcome = glib::MainContext::default().block_on(await_result(
                "a.txt",
                String::new,
                || false,
                || async {},
                || false,
                || async {},
                || true,
            ));
            assert!(outcome.is_err_and(|e| !e.is_empty()));
        });
    }

    #[test]
    fn the_wait_ends_with_the_result_the_daemon_publishes() {
        crate::ui::on_gtk_thread(|| {
            let json = r#"{"name":"a.txt","ok":false,"message":"nope"}"#;
            let outcome = glib::MainContext::default().block_on(await_result(
                "a.txt",
                || json.to_owned(),
                || false,
                || async {},
                || false,
                || async {},
                || false,
            ));
            assert_eq!(outcome.unwrap().message, "nope");
        });
    }

    /// Stop pressed after the whole file went to the daemon reaches it once,
    /// from the wait for the result.
    #[test]
    fn a_stop_pressed_while_waiting_for_the_result_tells_the_daemon_once() {
        crate::ui::on_gtk_thread(|| {
            let told = Rc::new(Cell::new(0));
            let polls = Cell::new(0);
            // Polls after the stop, so a second StopFile would be seen.
            let after = Cell::new(0);
            let outcome = glib::MainContext::default().block_on(await_result(
                "a.txt",
                || {
                    if told.get() > 0 {
                        after.set(after.get() + 1);
                    }
                    if after.get() > 3 {
                        r#"{"name":"a.txt","ok":true,"message":""}"#.to_owned()
                    } else {
                        String::new()
                    }
                },
                || false,
                || async {},
                || {
                    polls.set(polls.get() + 1);
                    polls.get() > 1
                },
                || {
                    told.set(told.get() + 1);
                    async {}
                },
                || false,
            ));
            assert!(outcome.is_ok());
            assert_eq!(told.get(), 1);
        });
    }

    /// A daemon that ends the job without reading leaves the writes waiting
    /// on a full socket: its result must end the feed, as the user's Stop
    /// must, or the dialog hangs on "Stopping…".
    #[test]
    fn a_stalled_daemon_gives_way_to_its_result_and_to_stop() {
        crate::ui::on_gtk_thread(|| {
            for (stop, end, fed) in [(true, false, Fed::Some), (false, true, Fed::Ended)] {
                // Never read: the writes fill the socket and stall.
                let (write, _unread) = std::os::unix::net::UnixStream::pair().unwrap();
                let sink = gio::UnixOutputStream::take_fd(OwnedFd::from(write));
                let audio = glib::Bytes::from_owned(vec![0u8; 16 << 20]);
                let source = gio::MemoryInputStream::from_bytes(&audio);
                // Said only once the socket is full and a write waits.
                let late = Rc::new(Cell::new(false));
                glib::timeout_add_local_once(Duration::from_millis(500), {
                    let late = Rc::clone(&late);
                    move || late.set(true)
                });
                let outcome = glib::MainContext::default().block_on(async {
                    let fed = feed(
                        source.upcast_ref(),
                        sink.upcast_ref(),
                        || stop && late.get(),
                        || end && late.get(),
                        |_| {},
                    );
                    glib::future_with_timeout(Duration::from_secs(5), Box::pin(fed)).await
                });
                assert_eq!(outcome.expect("the feed gives way").unwrap(), fed);
            }
        });
    }

    /// Stop on a stalled pipe: once the feed has given way the write end
    /// must be shut, so the daemon reads the end of the audio at once.
    #[test]
    fn stopping_a_stalled_feed_closes_the_write_end() {
        crate::ui::on_gtk_thread(|| {
            use std::io::Read;
            let (write, mut unread) = std::os::unix::net::UnixStream::pair().unwrap();
            let sink = gio::UnixOutputStream::take_fd(OwnedFd::from(write));
            let audio = glib::Bytes::from_owned(vec![0u8; 16 << 20]);
            let source = gio::MemoryInputStream::from_bytes(&audio);
            let late = Rc::new(Cell::new(false));
            glib::timeout_add_local_once(Duration::from_millis(500), {
                let late = Rc::clone(&late);
                move || late.set(true)
            });
            glib::MainContext::default().block_on(async {
                feed(
                    source.upcast_ref(),
                    sink.upcast_ref(),
                    || late.get(),
                    || false,
                    |_| {},
                )
                .await
                .unwrap();
                shut(sink).await;
            });
            unread
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut sink_bytes = Vec::new();
            unread
                .read_to_end(&mut sink_bytes)
                .expect("the reader reaches the end of the audio");
        });
    }

    /// The write given up on ends a moment after Stop, and the stream
    /// refuses to close until then: the pipe must still be shut, even
    /// while something else holds the stream.
    #[test]
    fn a_pipe_held_by_a_write_still_ending_is_shut() {
        crate::ui::on_gtk_thread(|| {
            use std::io::Read;
            let (write, mut unread) = std::os::unix::net::UnixStream::pair().unwrap();
            let sink = gio::UnixOutputStream::take_fd(OwnedFd::from(write));
            let held = sink.clone();
            let audio = glib::Bytes::from_owned(vec![0u8; 16 << 20]);
            let source = gio::MemoryInputStream::from_bytes(&audio);
            let late = Rc::new(Cell::new(false));
            glib::timeout_add_local_once(Duration::from_millis(500), {
                let late = Rc::clone(&late);
                move || late.set(true)
            });
            glib::MainContext::default().block_on(async {
                feed(
                    source.upcast_ref(),
                    sink.upcast_ref(),
                    || late.get(),
                    || false,
                    |_| {},
                )
                .await
                .unwrap();
                shut(sink).await;
            });
            unread
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            unread
                .read_to_end(&mut bytes)
                .expect("the reader reaches the end of the audio");
            drop(held);
        });
    }

    #[test]
    fn progress_after_stop_keeps_saying_stopping() {
        crate::ui::on_gtk_thread(|| {
            let (bar, status, _, _) = panel();
            status.set_label("Stopping\u{2026}");
            show_progress(&bar, &status, true, 1.0, None);
            assert_eq!(status.label(), "Stopping\u{2026}");
            show_progress(&bar, &status, true, 0.3, Some(100.0));
            assert_eq!(status.label(), "Stopping\u{2026}");
            show_progress(&bar, &status, false, 0.5, Some(100.0));
            assert_eq!(status.label(), "Sending audio 0:50 of 1:40");
        });
    }

    #[test]
    fn a_closed_pipe_ends_the_feed_with_the_daemons_word() {
        crate::ui::on_gtk_thread(|| {
            let (write, read) = std::os::unix::net::UnixStream::pair().unwrap();
            drop(read);
            let sink = gio::UnixOutputStream::take_fd(OwnedFd::from(write));
            let source =
                gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(vec![0u8; 1 << 20]));
            let outcome = glib::MainContext::default().block_on(feed(
                source.upcast_ref(),
                sink.upcast_ref(),
                || false,
                || false,
                |_| {},
            ));
            assert!(outcome.is_err(), "{outcome:?}");
        });
    }

    #[test]
    fn renaming_speaker_2_in_the_result_dialog_rewrites_the_txt_file() {
        crate::ui::on_gtk_thread(|| {
            use myna_core::diarization::{SpeakerSummary, SpeakerTranscript, TranscriptParagraph};

            fn find_by_name(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
                if root.widget_name() == name {
                    return Some(root.clone());
                }
                let mut child = root.first_child();
                while let Some(c) = child {
                    if let Some(found) = find_by_name(&c, name) {
                        return Some(found);
                    }
                    child = c.next_sibling();
                }
                None
            }

            let dir = std::env::temp_dir().join(format!("myna-gtk-rename-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("meeting.txt");
            let transcript = SpeakerTranscript {
                speakers: vec![
                    SpeakerSummary {
                        id: 1,
                        default_label: "Speaker 1".into(),
                        sample: "Welcome everyone.".into(),
                    },
                    SpeakerSummary {
                        id: 2,
                        default_label: "Speaker 2".into(),
                        sample: "Thanks for having me.".into(),
                    },
                ],
                paragraphs: vec![
                    TranscriptParagraph {
                        speaker: 1,
                        text: "Welcome everyone.".into(),
                    },
                    TranscriptParagraph {
                        speaker: 2,
                        text: "Thanks for having me.".into(),
                    },
                ],
            };
            std::fs::write(
                &file,
                format!("{}\n", transcript.render(&std::collections::HashMap::new())),
            )
            .unwrap();

            let (bar, status, open_text, open_folder) = panel();
            let speakers_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let result = FileResult {
                name: file.to_string_lossy().into(),
                ok: true,
                message: String::new(),
                saved: Some(vec![file.to_string_lossy().into()]),
                copied: false,
                speakers: Some(transcript),
            };
            settle(
                Ok(result),
                &bar,
                &status,
                &speakers_box,
                &open_text,
                &open_folder,
            );
            assert!(speakers_box.is_visible());

            let row_widget = find_by_name(speakers_box.upcast_ref(), "speaker-rename-2")
                .expect("speaker-rename-2 entry row");
            let entry = row_widget
                .downcast::<adw::EntryRow>()
                .expect("adw::EntryRow");
            entry.set_text("Bob");

            let updated = std::fs::read_to_string(&file).unwrap();
            assert_eq!(
                updated,
                "Speaker 1: Welcome everyone.\n\nBob: Thanks for having me.\n"
            );
            drop(std::fs::remove_dir_all(&dir));
        });
    }
}
