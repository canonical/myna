//! The live-captions window. A separate process from the daemon, which has no
//! display: it follows the daemon's `Captions` property on the session bus
//! and shows the words of the switched-on captions graph that has some.
//! Closing it only closes the window; a graph is switched off in Myna
//! Settings.

mod host;
mod model;
mod overlay;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gio::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use myna_core::diarization::resolved_speaker_name;
use myna_settings::captions_look::{Labels, Look};

/// How long the box says the captions are off before it goes.
#[cfg(not(test))]
const FAREWELL: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(test)]
const FAREWELL: std::time::Duration = std::time::Duration::from_millis(1200);

const APP_ID: &str = "com.canonical.Myna.Captions";
const BUS_NAME: &str = "com.canonical.Myna.Dictation";
const OBJECT_PATH: &str = "/com/canonical/Myna/Dictation";

/// Hold the run-time lock that keeps one window up. A bus name would do it
/// but the store holds a snap that owns one for review.
#[expect(
    clippy::incompatible_msrv,
    reason = "myna-captions ships in the snap on Rust 1.99, not noble deb"
)]
fn single_instance() -> Option<std::fs::File> {
    let path = glib::user_runtime_dir().join("myna-captions.lock");
    let file = std::fs::File::create(path).ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// A `--host` this session cannot run: retrying cannot help (`EX_CONFIG`).
const EXIT_WRONG_SESSION: u8 = 78;

fn main() -> glib::ExitCode {
    let host = match argument("--host").map(|name| host::Kind::parse(&name).ok_or(name)) {
        None => None,
        Some(Ok(kind)) => Some(kind),
        Some(Err(name)) => {
            myna_core::info_log!("captions", "unknown host {name}");
            return glib::ExitCode::new(EXIT_WRONG_SESSION);
        }
    };
    if let Some(kind) = host {
        gtk::gdk::set_allowed_backends(kind.backend());
        if gtk::init().is_err() || !kind.display_supports() {
            myna_core::info_log!("captions", "--host {kind:?}: the display cannot host it");
            return glib::ExitCode::new(EXIT_WRONG_SESSION);
        }
    }
    let Some(_lock) = single_instance() else {
        return glib::ExitCode::SUCCESS;
    };
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| activate(app, host));
    app.run_with_args::<&str>(&[])
}

/// The value after `flag` on the command line.
fn argument(flag: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next();
        }
    }
    None
}

/// The captions graph to show instead of the one with words, from the
/// command line's `--graph <id>`.
fn preferred() -> Option<String> {
    argument("--graph")
}

/// Draw the caption in the look the daemon published, when it changed.
fn follow_look(caption: &overlay::Caption, last: &RefCell<Option<Look>>, wire: &str) {
    let now = Look::from_wire(wire);
    if last.borrow().as_ref() == Some(&now) {
        return;
    }
    overlay::follow(caption, &now);
    last.replace(Some(now));
}

type RenderSlot = Rc<RefCell<Option<Rc<dyn Fn(&str)>>>>;

/// More speakers than this are a row nobody reads: they fold into one button.
const MOST_SPEAKERS: usize = 4;

/// The entry that renames speaker `id`, for this session only.
fn rename_entry(
    id: u32,
    names_snap: &HashMap<u32, String>,
    speaker_names: &Rc<RefCell<HashMap<u32, String>>>,
    last: &Rc<RefCell<String>>,
    show_cell: &RenderSlot,
    pop: &gtk::Popover,
) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .text(names_snap.get(&id).map_or("", String::as_str))
        .placeholder_text(format!("Speaker {id}"))
        .build();
    let (names_ref, last_ref, show_ref, pop_ref) = (
        Rc::clone(speaker_names),
        Rc::clone(last),
        Rc::clone(show_cell),
        pop.clone(),
    );
    entry.connect_activate(move |e| {
        let raw = e.text().to_string();
        if raw.trim().is_empty() {
            names_ref.borrow_mut().remove(&id);
        } else {
            names_ref.borrow_mut().insert(id, raw.trim().to_owned());
        }
        pop_ref.popdown();
        if let Some(cb) = show_ref.borrow().as_ref() {
            cb(&last_ref.borrow().clone());
        }
    });
    entry
}

fn sync_speaker_chips(
    chip_bar: &gtk::Box,
    chip_key: &RefCell<String>,
    speakers: &[u32],
    names_snap: &HashMap<u32, String>,
    speaker_names: &Rc<RefCell<HashMap<u32, String>>>,
    last: &Rc<RefCell<String>>,
    show_cell: &RenderSlot,
) {
    let key = speakers
        .iter()
        .map(|id| format!("{id}:{}", resolved_speaker_name(*id, names_snap)))
        .collect::<Vec<_>>()
        .join("|");
    if *chip_key.borrow() == key {
        return;
    }
    chip_key.replace(key);
    while let Some(child) = chip_bar.first_child() {
        chip_bar.remove(&child);
    }
    let rename =
        |id, pop: &gtk::Popover| rename_entry(id, names_snap, speaker_names, last, show_cell, pop);
    if speakers.len() > MOST_SPEAKERS {
        let pop = gtk::Popover::new();
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for &id in speakers {
            rows.append(&rename(id, &pop));
        }
        pop.set_child(Some(&rows));
        let all = gtk::MenuButton::builder()
            .label(format!("{} speakers", speakers.len()))
            .css_classes(["flat"])
            .popover(&pop)
            .build();
        chip_bar.append(&all);
        return;
    }
    for &id in speakers {
        let pop = gtk::Popover::new();
        pop.set_child(Some(&rename(id, &pop)));
        let chip = gtk::MenuButton::builder()
            .label(resolved_speaker_name(id, names_snap))
            .css_classes(["flat"])
            .popover(&pop)
            .build();
        chip_bar.append(&chip);
    }
}

/// The pill's title, and the speaker chips put beside it (names kept for the
/// session only).
fn title_parts(pill: &gtk::Widget) -> (Option<gtk::Label>, gtk::Box) {
    let title = pill
        .first_child()
        .and_then(|grip| grip.next_sibling())
        .and_downcast::<gtk::Label>();
    let chip_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    if let Some(pill) = pill.downcast_ref::<gtk::Box>() {
        pill.append(&chip_bar);
        // Last, where the eye ends on the pill.
        if let Some(turn_off) = overlay::turn_off_in(pill) {
            pill.reorder_child_after(&turn_off, Some(&chip_bar));
        }
    }
    (title, chip_bar)
}

/// Let `kind` host `window`: it moves itself by `pill` where it must, and
/// takes the keyboard only while a speaker in `chips` is being renamed.
fn hosted(kind: host::Kind, window: &gtk::Window, pill: &gtk::Widget, chips: &gtk::Box) {
    // GTK's own input method, not the session's: through IBus the window
    // would hold an input context that KWin's input method takes for the
    // focused one, and dictated text went to it rather than the field.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_im_module(Some("gtk-im-context-simple"));
    }
    let host = Rc::new(host::Host::install(kind, window));
    overlay::moves_itself(window, pill, host.mover(), host.resizer());
    // The keyboard comes in as a speaker button is pressed, before its list
    // opens: a layer surface changing its keyboard mode dismisses an open
    // popover. It goes again when the list closes.
    let press = gtk::GestureClick::new();
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    let opened = Rc::clone(&host);
    press.connect_pressed(move |_, _, _, _| opened.take_keys(true));
    chips.add_controller(press);
    let children = chips.observe_children();
    children.connect_items_changed(move |children, at, _, added| {
        for item in at..at + added {
            let Some(pop) = children
                .item(item)
                .and_downcast::<gtk::MenuButton>()
                .and_then(|button| button.popover())
            else {
                continue;
            };
            let closed = Rc::clone(&host);
            pop.connect_closed(move |_| closed.take_keys(false));
        }
    });
    // The list stops telling once dropped: the chips keep it.
    chips.connect_destroy(move |_| {
        let _: &gio::ListModel = &children;
    });
}

/// The close button and Escape hide the captions of the setup in `shown`
/// until it is off, as on GNOME: the ids of those closed.
fn close_until_off(
    window: &gtk::Window,
    shown: &Rc<RefCell<String>>,
) -> Rc<RefCell<HashSet<String>>> {
    let closed: Rc<RefCell<HashSet<String>>> = Rc::default();
    let (shown, kept) = (Rc::clone(shown), Rc::clone(&closed));
    window.connect_close_request(move |window| {
        let id = shown.borrow().clone();
        if !id.is_empty() {
            closed.borrow_mut().insert(id);
        }
        window.set_visible(false);
        glib::Propagation::Stop
    });
    kept
}

/// Say the controls' words as the daemon words them, when they change.
fn say_labels(window: &gtk::Window, labels: &Rc<RefCell<Labels>>) -> Rc<dyn Fn(&str)> {
    let (window, labels) = (window.downgrade(), Rc::clone(labels));
    Rc::new(move |wire: &str| {
        let now = Labels::from_wire(wire);
        if *labels.borrow() == now {
            return;
        }
        if let Some(window) = window.upgrade() {
            overlay::set_labels(&window, &now);
        }
        labels.replace(now);
    })
}

/// `text` under the step's notice line, if there is one.
fn with_notice(notice: Option<String>, text: String, stable: usize) -> (String, usize) {
    match notice {
        Some(note) => (format!("{note}{text}"), note.len() + stable),
        None => (text, stable),
    }
}

/// Show what was last published again every so often: words age, and the
/// farewell ends, without the daemon saying anything.
fn redraw_often(show: &Rc<dyn Fn(&str)>, last: &Rc<RefCell<String>>) {
    let (show, last) = (Rc::clone(show), Rc::clone(last));
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        let json = last.borrow().clone();
        show(&json);
        glib::ControlFlow::Continue
    });
}

/// Bring the window up if it is not.
fn present(window: &gtk::Window) {
    if !window.is_visible() {
        window.present();
    }
}

/// While the farewell lasts, the box says the captions are off and nothing
/// else; true until it is over.
fn say_farewell(
    farewell: &Cell<Option<std::time::Instant>>,
    labels: &Labels,
    caption: &overlay::Caption,
    window: &gtk::Window,
) -> bool {
    let Some(until) = farewell.get() else {
        overlay::set_controls(window, true);
        return false;
    };
    if std::time::Instant::now() >= until {
        farewell.set(None);
        overlay::set_controls(window, true);
        return false;
    }
    overlay::set_controls(window, false);
    caption.set_text(labels.off_notice.clone(), labels.off_notice.len());
    present(window);
    true
}

/// What Turn Off does: ask the daemon to switch the setup in `shown` off, the
/// switch Settings shows, and say so in the box for a few seconds.
fn turn_off(
    proxy: &Rc<RefCell<Option<gio::DBusProxy>>>,
    shown: &Rc<RefCell<String>>,
    farewell: &Rc<Cell<Option<std::time::Instant>>>,
    render: &RenderSlot,
) -> impl Fn() + 'static {
    let (proxy, shown, farewell, render) = (
        Rc::clone(proxy),
        Rc::clone(shown),
        Rc::clone(farewell),
        Rc::clone(render),
    );
    move || {
        let id = shown.borrow().clone();
        let Some(proxy) = proxy.borrow().clone().filter(|_| !id.is_empty()) else {
            return;
        };
        farewell.set(Some(std::time::Instant::now() + FAREWELL));
        let undone = Rc::clone(&farewell);
        proxy.call(
            "TurnOffCaptions",
            Some(&(id,).to_variant()),
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            gio::Cancellable::NONE,
            move |reply| {
                if let Err(e) = reply {
                    myna_core::info_log!("captions", "cannot turn the captions off: {e}");
                    undone.set(None);
                }
            },
        );
        if let Some(render) = render.borrow().as_ref() {
            render("");
        }
    }
}

/// Ask the daemon for what the setup in `shown` said before.
fn older_words(
    proxy: &gio::DBusProxy,
    names: &Rc<RefCell<HashMap<u32, String>>>,
    shown: &Rc<RefCell<String>>,
) -> overlay::Ask {
    let (proxy, names, shown) = (proxy.clone(), Rc::clone(names), Rc::clone(shown));
    Rc::new(move |before, answer| {
        let names = Rc::clone(&names);
        let asked = (shown.borrow().clone(), before).to_variant();
        proxy.call(
            "CaptionsPast",
            Some(&asked),
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            gio::Cancellable::NONE,
            move |reply| {
                // A daemon from before it, or none: nothing further back.
                let page = reply
                    .ok()
                    .and_then(|reply| reply.get::<(String,)>())
                    .and_then(|(json,)| model::Page::parse(&json));
                answer(page.map(|page| (page.text(&names.borrow()), page.before)));
            },
        );
    })
}

fn connect_dbus_proxy(
    show: &Rc<dyn Fn(&str)>,
    caption: &overlay::Caption,
    look: &Rc<RefCell<Option<Look>>>,
    names: &Rc<RefCell<HashMap<u32, String>>>,
    shown: &Rc<RefCell<String>>,
    proxy: &Rc<RefCell<Option<gio::DBusProxy>>>,
    chrome: &Rc<dyn Fn(&str)>,
) {
    let proxy = Rc::clone(proxy);
    gio::DBusProxy::for_bus(
        gio::BusType::Session,
        gio::DBusProxyFlags::NONE,
        None,
        BUS_NAME,
        OBJECT_PATH,
        BUS_NAME,
        gio::Cancellable::NONE,
        glib::clone!(
            #[strong]
            proxy,
            #[strong]
            show,
            #[strong]
            caption,
            #[strong]
            look,
            #[strong]
            names,
            #[strong]
            shown,
            #[strong]
            chrome,
            move |made| {
                let made = match made {
                    Ok(made) => made,
                    Err(e) => {
                        myna_core::info_log!("captions", "cannot reach the session bus: {e}");
                        return;
                    }
                };
                caption.ask_with(older_words(&made, &names, &shown));
                let read = {
                    let (made, show) = (made.clone(), Rc::clone(&show));
                    let (caption, look) = (caption.clone(), Rc::clone(&look));
                    move || {
                        // No owner is no daemon: nothing to show.
                        let json = made
                            .name_owner()
                            .and_then(|_| made.cached_property("Captions"))
                            .and_then(|v| v.str().map(str::to_owned))
                            .unwrap_or_default();
                        show(&json);
                        let wire = made
                            .name_owner()
                            .and_then(|_| made.cached_property("CaptionsLook"))
                            .and_then(|v| v.str().map(str::to_owned))
                            .unwrap_or_default();
                        follow_look(&caption, &look, &wire);
                        chrome(&wire);
                    }
                };
                made.connect_local("g-properties-changed", false, {
                    let read = read.clone();
                    move |_| {
                        read();
                        None
                    }
                });
                made.connect_notify_local(Some("g-name-owner"), {
                    let read = read.clone();
                    move |_, _| read()
                });
                read();
                proxy.replace(Some(made));
            }
        ),
    );
}

fn activate(app: &adw::Application, host: Option<host::Kind>) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    overlay::install_css();
    let caption = overlay::Caption::new(overlay::Style::default());
    let (window, title_box, _) = overlay::window(app, "", &caption);
    window.set_default_size(host::DEFAULT_SIZE.0, host::DEFAULT_SIZE.1);
    let (title, chip_bar) = title_parts(&title_box);
    if let Some(kind) = host {
        hosted(kind, &window, &title_box, &chip_bar);
    }
    let speaker_names: Rc<RefCell<HashMap<u32, String>>> = Rc::default();
    let chip_key: Rc<RefCell<String>> = Rc::default();
    let (proxy, show_slot): (Rc<RefCell<Option<gio::DBusProxy>>>, RenderSlot) =
        (Rc::default(), Rc::default());
    let preferred = preferred();
    let look: Rc<RefCell<Option<Look>>> = Rc::default();
    let last = Rc::new(RefCell::new(String::new()));
    // The setup whose words are up.
    let shown: Rc<RefCell<String>> = Rc::default();
    let closed = close_until_off(&window, &shown);
    let (labels, farewell): (Rc<RefCell<Labels>>, Rc<Cell<Option<std::time::Instant>>>) =
        (Rc::default(), Rc::default());
    let presence = Rc::new(RefCell::new(model::Presence::default()));
    let show: Rc<dyn Fn(&str)> = {
        let (window, caption, look) = (window.downgrade(), caption.clone(), Rc::clone(&look));
        let closed = Rc::clone(&closed);
        let (last, presence) = (Rc::clone(&last), Rc::clone(&presence));
        let (show_cell, shown) = (Rc::clone(&show_slot), Rc::clone(&shown));
        let speaker_names = Rc::clone(&speaker_names);
        let (labels, farewell) = (Rc::clone(&labels), Rc::clone(&farewell));
        Rc::new(move |json: &str| {
            // Its toplevel list holds it; once destroyed it is not to be shown.
            let Some(window) = window.upgrade() else {
                return;
            };
            if *last.borrow() != json {
                last.replace(json.to_owned());
            }
            if say_farewell(&farewell, &labels.borrow(), &caption, &window) {
                return;
            }
            let mut captions = model::parse(json);
            closed
                .borrow_mut()
                .retain(|id| captions.iter().any(|c| c.id == *id));
            captions.retain(|c| !closed.borrow().contains(&c.id));
            let chosen = model::choose(&captions, preferred.as_deref());
            // Being read: it stays as it is until its reader is done.
            let reading = |c: &model::Caption| c.id == *shown.borrow();
            if caption.scrolled() && chosen.is_some_and(reading) {
                return;
            }
            caption.to_latest();
            let fade = look.borrow().as_ref().is_none_or(Look::fades);
            let now = std::time::Instant::now();
            // A box the pointer is near, or a control holds, stays up: the
            // user is reaching for Turn Off.
            let up = presence.borrow_mut().visible(chosen, now, fade)
                || (window.is_visible() && caption.held());
            let notice = presence.borrow().notice(now).map(|n| format!("{n}\n"));
            let names_snap = speaker_names.borrow().clone();
            match model::view_with_names(&captions, preferred.as_deref(), &names_snap)
                .filter(|_| up)
            {
                Some(view) => {
                    if let Some(label) = &title {
                        label.set_text(&view.title);
                    }
                    sync_speaker_chips(
                        &chip_bar,
                        &chip_key,
                        &view.speakers,
                        &names_snap,
                        &speaker_names,
                        &last,
                        &show_cell,
                    );
                    let (text, stable) = with_notice(notice, view.text, view.stable);
                    caption.set_text(text, stable);
                    if let Some(chosen) = chosen {
                        shown.borrow_mut().clone_from(&chosen.id);
                        caption.set_past(chosen.past);
                    }
                    present(&window);
                }
                None => window.set_visible(false),
            }
        })
    };
    show_slot.replace(Some(Rc::clone(&show)));
    redraw_often(&show, &last);
    overlay::on_turn_off(&window, turn_off(&proxy, &shown, &farewell, &show_slot));
    connect_dbus_proxy(
        &show,
        &caption,
        &look,
        &speaker_names,
        &shown,
        &proxy,
        &say_labels(&window, &labels),
    );
    // The application is held while the window is hidden for want of captions.
    std::mem::forget(app.hold());
}

#[cfg(test)]
mod tests {
    use super::overlay::tests::{all, application, on_gtk_thread, until};
    use super::*;

    const DAEMON: &str = r#"<node><interface name="com.canonical.Myna.Dictation">
        <method name="CaptionsPast">
            <arg type="s" direction="in"/><arg type="t" direction="in"/>
            <arg type="s" direction="out"/>
        </method>
        <method name="TurnOffCaptions"><arg type="s" direction="in"/></method>
        <property name="Captions" type="s" access="read"/>
        <property name="CaptionsLook" type="s" access="read"/>
    </interface></node>"#;

    fn captions(id: &str, text: &str, past: u64) -> String {
        format!(
            r#"{{"captions":[{{"id":"{id}","name":"{id}","status":"listening",
                "text":"{text}","stable":{},"past":{past}}}]}}"#,
            text.len()
        )
    }

    /// A daemon on the bus, saying what `says` holds.
    struct Daemon {
        bus: gio::DBusConnection,
        says: Rc<RefCell<String>>,
        asked: Rc<RefCell<Vec<(String, u64)>>>,
        /// The setups the window asked to have turned off.
        turned_off: Rc<RefCell<Vec<String>>>,
        look: Rc<RefCell<String>>,
        served: Option<gio::RegistrationId>,
        name: Option<gio::OwnerId>,
    }

    impl Daemon {
        fn new(says: String) -> Self {
            let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
            let says = Rc::new(RefCell::new(says));
            let asked: Rc<RefCell<Vec<(String, u64)>>> = Rc::default();
            let turned_off: Rc<RefCell<Vec<String>>> = Rc::default();
            let look = Rc::new(RefCell::new(String::from("{}")));
            let node = gio::DBusNodeInfo::for_xml(DAEMON).unwrap();
            let served = bus
                .register_object(OBJECT_PATH, &node.lookup_interface(BUS_NAME).unwrap())
                .method_call({
                    let (asked, turned_off) = (Rc::clone(&asked), Rc::clone(&turned_off));
                    move |_, _, _, _, method, args, call| {
                        if method == "TurnOffCaptions" {
                            let (id,): (String,) = args.get().unwrap();
                            turned_off.borrow_mut().push(id);
                            call.return_value(None);
                            return;
                        }
                        asked.borrow_mut().push(args.get().unwrap());
                        let page = r#"{"said":[{"speaker":2,"text":"Before."}],"before":0}"#;
                        call.return_value(Some(&(page,).to_variant()));
                    }
                })
                .property({
                    let (says, look) = (Rc::clone(&says), Rc::clone(&look));
                    move |_, _, _, _, name| match name {
                        "Captions" => says.borrow().to_variant(),
                        "CaptionsLook" => look.borrow().to_variant(),
                        _ => "".to_variant(),
                    }
                })
                .build()
                .unwrap();
            let name = gio::bus_own_name_on_connection(
                &bus,
                BUS_NAME,
                gio::BusNameOwnerFlags::NONE,
                |_, _| {},
                |_, _| {},
            );
            Self {
                bus,
                says,
                asked,
                turned_off,
                look,
                served: Some(served),
                name: Some(name),
            }
        }

        fn publish_look(&self, json: &str) {
            self.look.replace(json.to_owned());
            let changed = HashMap::from([("CaptionsLook", json.to_variant())]);
            let args = (BUS_NAME, changed, Vec::<String>::new()).to_variant();
            self.bus
                .emit_signal(
                    None,
                    OBJECT_PATH,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    Some(&args),
                )
                .unwrap();
        }

        fn publish(&self, json: &str) {
            self.says.replace(json.to_owned());
            let changed = HashMap::from([("Captions", json.to_variant())]);
            let args = (BUS_NAME, changed, Vec::<String>::new()).to_variant();
            self.bus
                .emit_signal(
                    None,
                    OBJECT_PATH,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    Some(&args),
                )
                .unwrap();
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            if let Some(name) = self.name.take() {
                gio::bus_unown_name(name);
            }
            if let Some(served) = self.served.take() {
                self.bus.unregister_object(served).unwrap();
            }
        }
    }

    /// The window against a daemon on the bus: the words it publishes, and
    /// those it only gives when asked.
    #[test]
    fn scrolling_up_reads_what_the_daemon_kept_and_holds_the_window_still() {
        on_gtk_thread(|| {
            let daemon = Daemon::new(captions("talk", "Now.", 5));
            let (asked, publish) = (&daemon.asked, |json: String| daemon.publish(&json));

            let app = application();
            activate(&app, None);
            let window = app.windows().into_iter().next().expect("the window");
            let caption = all(window.upcast_ref())
                .into_iter()
                .find_map(|w| w.downcast::<overlay::Caption>().ok())
                .expect("the caption");
            until("the published words show", || caption.reads() == ["Now."]);
            until("the window is up", || caption.height() > 0);

            caption.scroll(1.0);
            until("the kept words show", || {
                caption.reads() == ["Speaker 2: Before.", "Now."]
            });
            assert_eq!(*asked.borrow(), [("talk".to_owned(), 5)]);

            publish(captions("talk", "Now. And later.", 5));
            let start = std::time::Instant::now();
            until("a few redraws", || start.elapsed().as_millis() > 600);
            assert_eq!(caption.reads(), ["Speaker 2: Before.", "Now."]);
            caption.to_latest();
            until("the newest words are back", || {
                caption.reads() == ["Now. And later."]
            });

            caption.scroll(1.0);
            assert!(caption.scrolled());
            publish(captions("other", "Someone else.", 0));
            until("another setup is not held back", || {
                caption.reads() == ["Someone else."]
            });

            window.destroy();
        });
    }

    /// The labels of the speaker buttons `speakers` make.
    fn chips(speakers: &[u32]) -> Vec<(String, bool)> {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let (names, last, slot) = (Rc::default(), Rc::default(), RenderSlot::default());
        sync_speaker_chips(
            &bar,
            &RefCell::default(),
            speakers,
            &HashMap::new(),
            &names,
            &last,
            &slot,
        );
        all(bar.upcast_ref())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::MenuButton>().ok())
            .map(|b| {
                (
                    b.label().unwrap_or_default().to_string(),
                    b.has_css_class("pill"),
                )
            })
            .collect()
    }

    #[test]
    fn four_speakers_are_named_and_more_fold_into_one_button() {
        on_gtk_thread(|| {
            let named = |n| (format!("Speaker {n}"), false);
            assert_eq!(
                chips(&[1, 2, 3, 4]),
                [named(1), named(2), named(3), named(4)]
            );
            assert_eq!(
                chips(&[1, 2, 3, 4, 5, 6, 7]),
                [("7 speakers".to_owned(), false)]
            );
        });
    }

    #[test]
    fn closed_captions_stay_closed_until_their_setup_comes_back() {
        on_gtk_thread(|| {
            let daemon = Daemon::new(captions("talk", "Now.", 0));
            let app = application();
            activate(&app, None);
            let window = app.windows().into_iter().next().expect("the window");
            until("the window is up", || window.is_visible());
            let caption = all(window.upcast_ref())
                .into_iter()
                .find_map(|w| w.downcast::<overlay::Caption>().ok())
                .expect("the caption");

            caption.hold(Some(false), Some(false));
            window.close();
            daemon.publish(&captions("talk", "Now. And more.", 0));
            let start = std::time::Instant::now();
            until("the redraw timer comes round", || {
                start.elapsed().as_millis() > 600
            });
            assert!(
                !window.is_visible(),
                "it stays closed while its setup is on"
            );

            daemon.publish(r#"{"captions":[]}"#);
            until("the setup is off", || !window.is_visible());
            daemon.publish(&captions("talk", "Again.", 0));
            until("it comes back with its setup", || {
                window.is_visible() && caption.reads() == ["Again."]
            });
            window.destroy();
        });
    }

    fn turn_off_button(window: &gtk::Window) -> gtk::Button {
        all(window.upcast_ref())
            .into_iter()
            .find_map(|w| {
                w.downcast::<gtk::Button>()
                    .ok()
                    .filter(|b| b.widget_name() == "turn-off")
            })
            .expect("a Turn Off button")
    }

    #[test]
    fn turn_off_switches_the_setup_off_says_so_and_goes() {
        on_gtk_thread(|| {
            let daemon = Daemon::new(captions("talk", "Um.", 0));
            daemon.publish_look(
                r#"{"labels":{"turn_off":"Apagar","off_notice":"Subtitulos apagados."}}"#,
            );
            let app = application();
            activate(&app, None);
            let window = app.windows().into_iter().next().expect("the window");
            let caption = all(window.upcast_ref())
                .into_iter()
                .find_map(|w| w.downcast::<overlay::Caption>().ok())
                .expect("the caption");
            until("the words show", || caption.reads() == ["Um."]);
            let button = turn_off_button(&window);
            until("the daemon's words are on it", || {
                button.label().as_deref() == Some("Apagar")
            });
            assert!(button.is_focusable(), "reachable by keyboard");

            button.emit_clicked();
            until("the daemon is asked", || {
                *daemon.turned_off.borrow() == ["talk"]
            });
            daemon.publish(r#"{"captions":[]}"#);
            until("the box says it is off", || {
                caption.reads() == ["Subtitulos apagados."] && window.is_visible()
            });
            let hide = all(window.upcast_ref())
                .into_iter()
                .find(|w| w.widget_name() == "hide")
                .expect("the close button");
            assert!(
                !button.is_visible() && !hide.is_visible(),
                "nothing left to press while it says so"
            );
            until("the box goes", || !window.is_visible());
            window.destroy();
        });
    }

    #[test]
    fn a_box_the_pointer_is_near_does_not_go_when_its_source_stops() {
        on_gtk_thread(|| {
            let quiet = |playing: bool| {
                format!(
                    r#"{{"captions":[{{"id":"talk","name":"talk","status":"listening",
                    "text":"Um.","stable":3,"playing":{playing}}}]}}"#
                )
            };
            let daemon = Daemon::new(quiet(true));
            let app = application();
            activate(&app, None);
            let window = app.windows().into_iter().next().expect("the window");
            until("the window is up", || window.is_visible());
            let caption = all(window.upcast_ref())
                .into_iter()
                .find_map(|w| w.downcast::<overlay::Caption>().ok())
                .expect("the caption");
            caption.hold(Some(false), Some(true));
            daemon.publish(&quiet(false));
            let start = std::time::Instant::now();
            until("well past the time a paused box keeps its words", || {
                start.elapsed() > model::KEEP * 2
            });
            assert!(window.is_visible(), "the control has focus");
            caption.hold(Some(false), Some(false));
            until("it goes once nothing holds it", || !window.is_visible());
            window.destroy();
        });
    }
}
