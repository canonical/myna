//! Transcribing a file from the Settings window: a file dropped anywhere on
//! it, or sent to it by the file manager's Open With, is decoded here (this
//! process is not confined; GStreamer does it) and handed to the daemon as
//! PCM on a pipe. The dialog shows the progress and where the text went.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gettextrs::gettext;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_core::activity::{Activity, Announcement, Kind};
use myna_core::graphs::{Graphs, OUTPUT_DIR};

use crate::adapters::snapd_client::{DictationsAccess, SnapdError, UnixSocketSnapdClient};
use crate::command::CancellationToken;
use crate::transcribe::{self, FileResult};

const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";

thread_local! {
    static PENDING: RefCell<Vec<(gio::File, Option<String>)>> = const { RefCell::new(Vec::new()) };
    static CURRENT: RefCell<Option<Rc<Transcriber>>> = const { RefCell::new(None) };
}

/// Files the file manager sent before the window could take them.
pub fn open(files: &[gio::File]) {
    open_for(files, None);
}

/// Like `open`, through the setup `setup` when given, else the usual choice.
pub fn open_for(files: &[gio::File], setup: Option<&str>) {
    PENDING.with(|p| {
        p.borrow_mut()
            .extend(files.iter().map(|f| (f.clone(), setup.map(str::to_owned))))
    });
    if let Some(transcriber) = CURRENT.with(|c| c.borrow().clone()) {
        transcriber.take_pending();
    }
}

/// Ask for audio or video files and transcribe them as a drop would.
pub fn choose(from: &gtk::Widget) {
    choose_for(from, None);
}

/// Like `choose`, through the setup `setup` when given.
pub fn choose_for(from: &gtk::Widget, setup: Option<&str>) {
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
pub fn install(window: &adw::ApplicationWindow, overlay: &adw::ToastOverlay) -> Rc<Transcriber> {
    let transcriber = Rc::new(Transcriber {
        window: window.clone(),
        overlay: overlay.clone(),
        queue: RefCell::default(),
        busy: Cell::new(false),
    });
    accept_drops(window, {
        let transcriber = transcriber.clone();
        move |files| transcriber.submit(files)
    });
    CURRENT.with(|c| *c.borrow_mut() = Some(transcriber.clone()));
    transcriber.take_pending();
    transcriber
}

/// A drop target on `widget` for files, of one or many.
pub fn accept_drops(widget: &impl IsA<gtk::Widget>, dropped: impl Fn(Vec<gio::File>) + 'static) {
    let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
    target.set_types(&[gdk::FileList::static_type(), gio::File::static_type()]);
    target.connect_drop(move |_, value, _, _| {
        let files: Vec<gio::File> = if let Ok(list) = value.get::<gdk::FileList>() {
            list.files()
        } else if let Ok(file) = value.get::<gio::File>() {
            vec![file]
        } else {
            return false;
        };
        dropped(files);
        true
    });
    widget.add_controller(target);
}

pub struct Transcriber {
    window: adw::ApplicationWindow,
    overlay: adw::ToastOverlay,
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
    pub fn submit(self: &Rc<Self>, files: Vec<gio::File>) {
        self.submit_for(files.into_iter().map(|f| (f, None)).collect());
    }

    fn submit_for(self: &Rc<Self>, files: Vec<(gio::File, Option<String>)>) {
        let this = self.clone();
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
                this.overlay.add_toast(adw::Toast::new(&gettext(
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
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            Job::run(&this.window, &file, setup).await;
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
    async fn run(window: &adw::ApplicationWindow, file: &gio::File, chosen: Option<String>) {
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
        let allow = gtk::Button::builder()
            .label(gettext("Allow Access to {folder}").replace("{folder}", OUTPUT_DIR))
            .css_classes(["suggested-action"])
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
        arrange(
            &buttons,
            &[&cancel, &allow, &open_folder, &open_text, &close],
        );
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
            let (stop, skip, waiting) = (stop.clone(), skip.clone(), waiting.clone());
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
        let pulse = glib::timeout_add_local(Duration::from_millis(250), {
            let (bar, status, waiting) = (bar.clone(), status.clone(), waiting.clone());
            move || {
                if bar.fraction() == 0.0 {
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
            let (waiting, dialog) = (waiting.clone(), dialog.clone());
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
            let settings = crate::adapters::client_settings::GioClientSettings::open();
            settings
                .ok()
                .map(|s| Graphs::read(s.gio()))
                .and_then(|g| transcribe::setup_for(&g).map(|g| g.id.clone()))
        });
        let progress = {
            let (bar, status, stop) = (bar.clone(), status.clone(), stop.clone());
            move |fraction: f64, seconds: Option<f64>| {
                show_progress(&bar, &status, stop.get(), fraction, seconds);
            }
        };
        let outcome = match setup {
            Some(setup) => {
                transcribe_file(file, &name, &setup, &stop, &skip, &progress, watch.clone()).await
            }
            None => Err(gettext("There is no setup to run the file through.")),
        };
        pulse.remove();
        cancel.set_visible(false);
        close.set_visible(true);
        dialog.set_can_close(true);
        let done = Rc::new(Cell::new(false));
        let refused = matches!(&outcome, Ok(result) if !result.ok);
        settle(outcome, &bar, &status, &open_text, &open_folder);
        if refused {
            offer_access(Rc::new(UnixSocketSnapdClient::new()), &status, &allow).await;
        }
        dialog.set_default_widget(Some(&close));
        let closed = Rc::new(Cell::new(false));
        close.connect_clicked({
            let dialog = dialog.clone();
            move |_| {
                done.set(true);
                dialog.force_close();
            }
        });
        dialog.connect_closed({
            let closed = closed.clone();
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
    open_text: &gtk::Button,
    open_folder: &gtk::Button,
) {
    match outcome {
        Ok(result) if result.ok => {
            bar.set_fraction(1.0);
            status.set_label(&result.said());
            // The text is open only where a file was written.
            if let Some(first) = result.files().first() {
                open_text.set_visible(true);
                open_folder.set_visible(true);
                let uri = gio::File::for_path(output_dir().join(first)).uri();
                open_text.connect_clicked(move |_| {
                    let _ =
                        gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
                });
                let folder = gio::File::for_path(output_dir()).uri();
                open_folder.connect_clicked(move |_| {
                    let _ = gio::AppInfo::launch_default_for_uri(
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

/// After a save that failed, offer the grant of `Documents/Myna` when the
/// plug that allows it is not connected: one click asks snapd, which asks
/// the person once.
async fn offer_access(access: Rc<dyn DictationsAccess>, status: &gtk::Label, allow: &gtk::Button) {
    let said = gettext("Myna can now save in {folder}. Choose the file again.")
        .replace("{folder}", OUTPUT_DIR);
    let status = status.clone();
    offer_access_saying(access, allow, said, move |text| status.set_label(text)).await;
}

/// The grant behind `allow`, shown only while the plug is unconnected;
/// `say` tells the person how it went, `done` being what it says on success.
pub(crate) async fn offer_access_saying(
    access: Rc<dyn DictationsAccess>,
    allow: &gtk::Button,
    done: String,
    say: impl Fn(&str) + Clone + 'static,
) {
    if !matches!(access.granted(CancellationToken::new()).await, Ok(false)) {
        return;
    }
    allow.set_visible(true);
    allow.connect_clicked({
        let allow = allow.clone();
        move |_| {
            let (access, say, allow, done) =
                (access.clone(), say.clone(), allow.clone(), done.clone());
            allow.set_sensitive(false);
            glib::spawn_future_local(async move {
                match access.grant(CancellationToken::new()).await {
                    Ok(()) => {
                        allow.set_visible(false);
                        say(&done);
                    }
                    Err(SnapdError::Cancelled | SnapdError::AuthorizationDenied { .. }) => {
                        allow.set_sensitive(true);
                    }
                    Err(error) => {
                        allow.set_sensitive(true);
                        say(&gettext("Could not allow access: {why}")
                            .replace("{why}", &error.to_string()));
                    }
                }
            });
        }
    });
}

fn media_pipeline(uri: &str) -> Vec<String> {
    [
        "gst-launch-1.0",
        "-q",
        "uridecodebin",
        &format!("uri={uri}"),
        // The sound only: a video's pictures are never decoded.
        "caps=audio/x-raw",
        "!",
        "audioconvert",
        "!",
        "audioresample",
        "!",
        "audio/x-raw,format=S16LE,rate=16000,channels=1",
        "!",
        "fdsink",
        "fd=1",
    ]
    .map(str::to_owned)
    .to_vec()
}

const LATE_CONNECT_TRIES: u32 = 5;
const LATE_CONNECT_PAUSE: Duration = Duration::from_millis(1500);

/// Put the dialog's buttons in `row`: side by side, or at large text one
/// above the other, each as wide as the dialog with its words wrapping, so
/// that none runs past a narrow window.
fn arrange(row: &gtk::Box, buttons: &[&gtk::Button]) {
    let large =
        gtk::Settings::default().is_some_and(|s| crate::graphs_view::large_text(s.gtk_xft_dpi()));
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
    let seconds = probe_duration(&uri).await.ok_or_else(unreadable)?;

    let text = transcribe::text_name(name, |candidate| output_dir().join(candidate).exists());
    let connection = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(|e| e.to_string())?;
    let proxy = gio::DBusProxy::new_future(
        &connection,
        gio::DBusProxyFlags::DO_NOT_AUTO_START,
        None,
        Some(DICTATION_BUS),
        DICTATION_PATH,
        DICTATION_BUS,
    )
    .await
    .map_err(|e| gettext(transcribe::refusal(&e.to_string())))?;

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
        let watch = watch.clone();
        move |args| {
            let proxy = args[0].get::<gio::DBusProxy>().ok()?;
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
                    *published.lock().unwrap_or_else(|e| e.into_inner()) = Some(json);
                }
            }
        },
    );
    let outcome = retrying(LATE_CONNECT_TRIES, LATE_CONNECT_PAUSE, || {
        *published.lock().unwrap_or_else(|e| e.into_inner()) = None;
        hand_over(
            &connection,
            &proxy,
            &uri,
            seconds,
            &text,
            setup,
            stop,
            skip,
            progress,
            &published,
        )
    })
    .await;
    drop(subscription);
    outcome
}

/// Run `attempt` again, `pause` apart, while the daemon says a model was
/// connected after it started, up to `tries` times in all.
async fn retrying<F: std::future::Future<Output = Result<FileResult, String>>>(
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
#[allow(clippy::too_many_arguments)]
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
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default()
    };
    // Feed the daemon as it takes the audio.
    let argv = media_pipeline(uri);
    let argv: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
    let decoder = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_PIPE)
        .map_err(|_| gettext("Myna cannot decode audio here: GStreamer is missing."))?;
    let source = decoder.stdout_pipe().ok_or_else(unreadable)?;
    let sink = gio::UnixOutputStream::take_fd(OwnedFd::from(write));
    let fed = feed(
        &source,
        sink.upcast_ref(),
        || stop.get(),
        || transcribe::result_for(&result_json(), text).is_some(),
        |sent| progress(transcribe::fraction(sent, seconds), Some(seconds)),
    )
    .await;
    decoder.force_exit();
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
            let _ = proxy
                .call_future("SkipStep", None, gio::DBusCallFlags::NO_AUTO_START, 5_000)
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
    bar.set_fraction(fraction);
    if stopping {
        return;
    }
    status.set_label(&match seconds {
        Some(total) => gettext("Transcribed {done} of {total}")
            .replace("{done}", &transcribe::clock(fraction * total))
            .replace("{total}", &transcribe::clock(total)),
        None => gettext("Transcribing\u{2026}"),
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
        let len = chunk.len() as u64;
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
async fn unless<T>(
    op: impl std::future::Future<Output = T>,
    give_up: &impl Fn() -> bool,
) -> Option<T> {
    use std::task::Poll;
    let mut op = std::pin::pin!(op);
    let tick = || glib::timeout_future(Duration::from_millis(250));
    let mut timer = tick();
    std::future::poll_fn(|cx| loop {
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
    })
    .await
}

/// Wait for the result of the file saved as `text`, or for the daemon to
/// vanish, which ends the wait with an error.
async fn await_result<F: std::future::Future<Output = ()>>(
    text: &str,
    result_json: impl Fn() -> String,
    skip_asked: impl Fn() -> bool,
    skip_step: impl Fn() -> F,
    daemon_gone: impl Fn() -> bool,
) -> Result<FileResult, String> {
    loop {
        glib::timeout_future(Duration::from_millis(250)).await;
        if let Some(result) = transcribe::result_for(&result_json(), text) {
            return Ok(result);
        }
        if skip_asked() {
            skip_step().await;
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
        let down = down.clone();
        move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if !down.replace(true) {
                glib::spawn_future_local(async {
                    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
                        return;
                    };
                    let _ = connection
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

/// The length of the file in seconds, none when it is not media.
async fn probe_duration(uri: &str) -> Option<f64> {
    let probe = gio::Subprocess::newv(
        &[
            std::ffi::OsStr::new("gst-discoverer-1.0"),
            std::ffi::OsStr::new(uri),
        ],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )
    .ok()?;
    let (out, _) = probe.communicate_utf8_future(None).await.ok()?;
    if !probe.is_successful() {
        return None;
    }
    transcribe::parse_duration(&out?)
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
                .filter_map(|i| controllers.item(i)?.downcast::<gtk::DropTarget>().ok())
                .next()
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

    struct Access {
        granted: Cell<bool>,
        answer: RefCell<Option<SnapdError>>,
        grants: Cell<u32>,
    }

    #[async_trait::async_trait(?Send)]
    impl DictationsAccess for Access {
        async fn granted(&self, _: CancellationToken) -> Result<bool, SnapdError> {
            Ok(self.granted.get())
        }

        async fn grant(&self, _: CancellationToken) -> Result<(), SnapdError> {
            self.grants.set(self.grants.get() + 1);
            match self.answer.borrow_mut().take() {
                Some(error) => Err(error),
                None => {
                    self.granted.set(true);
                    Ok(())
                }
            }
        }
    }

    fn access(granted: bool) -> Rc<Access> {
        Rc::new(Access {
            granted: Cell::new(granted),
            answer: RefCell::default(),
            grants: Cell::new(0),
        })
    }

    fn settle_loop(done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done() && std::time::Instant::now() < deadline {
            glib::MainContext::default().iteration(false);
        }
    }

    #[test]
    fn a_missing_grant_is_offered_and_one_click_makes_it() {
        crate::ui::on_gtk_thread(|| {
            let (_, status, allow, _) = panel();
            status.set_label("Not saved: Myna is not allowed to use the folder Documents/Myna");
            let snapd = access(false);
            glib::spawn_future_local({
                let (snapd, status, allow) = (snapd.clone(), status.clone(), allow.clone());
                async move { offer_access(snapd, &status, &allow).await }
            });
            settle_loop(|| allow.is_visible());
            assert!(allow.is_visible(), "the grant is offered");
            assert!(status.label().starts_with("Not saved"), "the reason stays");

            allow.emit_clicked();
            settle_loop(|| snapd.grants.get() > 0 && !allow.is_visible());
            assert_eq!(snapd.grants.get(), 1);
            assert!(!allow.is_visible());
            assert_eq!(
                status.label(),
                "Myna can now save in Documents/Myna. Choose the file again."
            );
        });
    }

    #[test]
    fn a_declined_prompt_keeps_the_offer() {
        crate::ui::on_gtk_thread(|| {
            let (_, status, allow, _) = panel();
            let snapd = access(false);
            *snapd.answer.borrow_mut() = Some(SnapdError::Cancelled);
            glib::spawn_future_local({
                let (snapd, status, allow) = (snapd.clone(), status.clone(), allow.clone());
                async move { offer_access(snapd, &status, &allow).await }
            });
            settle_loop(|| allow.is_visible());
            allow.emit_clicked();
            settle_loop(|| snapd.grants.get() > 0);
            settle_loop(|| allow.is_sensitive());
            assert!(allow.is_visible() && allow.is_sensitive());
            assert_eq!(snapd.grants.get(), 1);
        });
    }

    #[test]
    fn a_granted_folder_offers_nothing() {
        crate::ui::on_gtk_thread(|| {
            let (_, status, allow, _) = panel();
            let snapd = access(true);
            let done = Rc::new(Cell::new(false));
            glib::spawn_future_local({
                let (snapd, status, allow, done) =
                    (snapd.clone(), status.clone(), allow.clone(), done.clone());
                async move {
                    offer_access(snapd, &status, &allow).await;
                    done.set(true);
                }
            });
            settle_loop(|| done.get());
            assert!(!allow.is_visible());
        });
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
            };
            settle(Ok(result), &bar, &status, &open_text, &open_folder);
            assert_eq!(
                status.label(),
                "This setup needs myna-whisper, which is not connected."
            );
            assert!(!bar.is_visible() && !open_text.is_visible());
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
            };
            settle(Ok(result), &bar, &status, &open_text, &open_folder);
            assert_eq!(status.label(), "Copied to the clipboard");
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
        use crate::processing_ui::tests::{NarrowWindow, NARROW};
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
            settle(Err("boom".into()), &bar, &status, &open_text, &open_folder);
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
            ));
            assert_eq!(outcome.unwrap().message, "nope");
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
                    let late = late.clone();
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
                let late = late.clone();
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
            assert_eq!(status.label(), "Transcribed 0:50 of 1:40");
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
    fn the_pipeline_asks_for_what_the_daemon_takes() {
        let argv = media_pipeline("file:///a%20b.mp3").join(" ");
        assert!(argv.contains("uri=file:///a%20b.mp3 caps=audio/x-raw !"));
        assert!(argv.contains("format=S16LE,rate=16000,channels=1"));
        assert!(argv.ends_with("fdsink fd=1"));
    }
}
