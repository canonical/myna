//! The live-captions window. A separate process from the daemon, which has no
//! display: it follows the daemon's `Captions` property on the session bus
//! and shows the words of the switched-on captions graph that has some.
//! Closing it only closes the window; a graph is switched off in Myna
//! Settings.

mod model;
mod overlay;

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use myna_core::captions_look::Look;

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

fn main() -> glib::ExitCode {
    let Some(_lock) = single_instance() else {
        return glib::ExitCode::SUCCESS;
    };
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(activate);
    app.run()
}

/// The captions graph to show instead of the one with words, from the
/// command line's `--graph <id>`.
fn preferred() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--graph" {
            return args.next();
        }
    }
    None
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

fn activate(app: &adw::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    overlay::install_css();
    let caption = overlay::Caption::new(overlay::Style::default());
    let (window, title, _reveal) = overlay::window(app, "", &caption);
    window.set_default_size(720, 150);
    let title = title
        .first_child()
        .and_then(|icon| icon.next_sibling())
        .and_downcast::<gtk::Label>();
    let preferred = preferred();
    let look: Rc<RefCell<Option<Look>>> = Rc::default();
    let last = Rc::new(RefCell::new(String::new()));
    let presence = Rc::new(RefCell::new(model::Presence::default()));
    let show = {
        let (window, caption, look) = (window.clone(), caption.clone(), look.clone());
        let (last, presence) = (last.clone(), presence.clone());
        Rc::new(move |json: &str| {
            if *last.borrow() != json {
                last.replace(json.to_owned());
            }
            let captions = model::parse(json);
            let chosen = model::choose(&captions, preferred.as_deref());
            let fade = look.borrow().as_ref().is_none_or(Look::fades);
            let up = presence
                .borrow_mut()
                .visible(chosen, std::time::Instant::now(), fade);
            let notice = presence
                .borrow()
                .notice(std::time::Instant::now())
                .map(|n| format!("{n}\n"));
            match model::view(&captions, preferred.as_deref()).filter(|_| up) {
                Some(view) => {
                    if let Some(label) = &title {
                        label.set_text(&view.title);
                    }
                    let (text, stable) = match notice {
                        Some(note) => (format!("{note}{}", view.text), note.len() + view.stable),
                        None => (view.text, view.stable),
                    };
                    caption.set_text(text, stable);
                    if !window.is_visible() {
                        window.present();
                    }
                }
                None => window.set_visible(false),
            }
        })
    };
    glib::timeout_add_local(std::time::Duration::from_millis(250), {
        let (show, last) = (show.clone(), last.clone());
        move || {
            let json = last.borrow().clone();
            show(&json);
            glib::ControlFlow::Continue
        }
    });
    let proxy: Rc<RefCell<Option<gio::DBusProxy>>> = Rc::default();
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
            move |made| {
                let made = match made {
                    Ok(made) => made,
                    Err(e) => {
                        eprintln!("myna-captions: cannot reach the session bus: {e}");
                        return;
                    }
                };
                let read = {
                    let (made, show) = (made.clone(), show.clone());
                    let (caption, look) = (caption.clone(), look.clone());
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
    // The application is held while the window is hidden for want of captions.
    std::mem::forget(app.hold());
}
