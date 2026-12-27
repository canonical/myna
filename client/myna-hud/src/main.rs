//! `myna-hud` — the dictation HUD renderer (feature 004, T124).
//!
//! Three modes, one binary:
//!
//! * **hosted** (default) — consume `com.canonical.Myna.Dictation` and render the
//!   pill. Under GNOME the `myna-shell` extension launches this through a
//!   `Meta.WaylandClient` and owns the window's placement (R21). With
//!   `--host x11` the HUD hosts itself on an X11 window manager, with
//!   `--host layer-shell` on a wlr-layer-shell compositor
//!   ([`myna_hud::host`]); a session or display it cannot host on exits
//!   [`EXIT_WRONG_SESSION`].
//! * `--lab` — the development lab: manual controls driving the identical
//!   renderer modules with no backend at all.
//! * `--serve-dbus` — publish a simulated `com.canonical.Myna.Dictation` so the real
//!   hosted path can be exercised without the Python daemon.
//!
//! GTK owns the main thread; the bus worker talks to it over a channel.

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_hud::bus::{self, BusEvent};
use myna_hud::dbus_consumer::DictationService;
use myna_hud::host;
use myna_hud::hud_logic::HudStyle;
use myna_hud::platform::Platform;
use myna_hud::signals::quit_on_signal;
use myna_hud::states::state_to_descriptor;
use myna_hud::window::HudWindow;
use myna_platform::Profile;

const APP_ID: &str = "com.canonical.Myna.Hud";

/// A `--host` this session cannot run: retrying cannot help (`EX_CONFIG`).
const EXIT_WRONG_SESSION: u8 = 78;

/// `None`: a desktop shell (GNOME's `myna-shell`) hosts the window, or nobody.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Hosted(Option<host::Kind>),
    #[cfg(dev_lab)]
    Lab,
    #[cfg(dev_lab)]
    ServeDbus,
}

#[expect(
    clippy::print_stderr,
    reason = "a HUD with no display has only stderr to say why"
)]
fn log_missing_display() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| "unset".into());
    let socket = std::env::var("WAYLAND_DISPLAY").ok().map(|display| {
        let dir = env("XDG_RUNTIME_DIR");
        std::path::Path::new(&dir).join(display).exists()
    });
    eprintln!(
        "myna-hud: no display (WAYLAND_DISPLAY={} socket_exists={socket:?} DISPLAY={} XDG_RUNTIME_DIR={})",
        env("WAYLAND_DISPLAY"),
        env("DISPLAY"),
        env("XDG_RUNTIME_DIR"),
    );
}

#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint prints argument and session-compatibility errors to stderr"
)]
fn main() -> glib::ExitCode {
    let mode = match parse_mode() {
        Ok(mode) => mode,
        Err(message) => {
            eprintln!("{message}");
            return glib::ExitCode::FAILURE;
        }
    };

    let platform = Platform::current();
    #[cfg_attr(
        not(dev_lab),
        expect(
            clippy::infallible_destructuring_match,
            reason = "Mode has additional Lab and ServeDbus variants under dev_lab"
        )
    )]
    let host = match mode {
        Mode::Hosted(host) => host,
        #[cfg(dev_lab)]
        _ => None,
    };
    if let Some(host) = host {
        let (kind, backend) = host.session();
        let session = &platform.session;
        if session.kind != kind {
            eprintln!(
                "myna-hud: --host {} needs a session of kind {kind:?}, this one is {session:?}",
                host.name()
            );
            return glib::ExitCode::new(EXIT_WRONG_SESSION);
        }
        gtk::gdk::set_allowed_backends(backend);
    } else if let Some(backend) = myna_hud::platform::backend_for(platform.session.kind) {
        // The display this process can reach is the only one GDK may try: on
        // a Wayland session with no `x11` plug it must not probe the X
        // socket, which AppArmor denies and the shell logs.
        gtk::gdk::set_allowed_backends(backend);
    }

    // Lab / serve-dbus are developer harnesses that you want to run
    // repeatedly (often several at once) without D-Bus single-instance
    // forwarding — e.g. `myna-hud --lab` alongside a hosted instance.
    // There `NON_UNIQUE` is correct. The hosted HUD (no flag) must be a
    // singleton owning `com.canonical.Myna.Hud` so `myna-desktop`'s
    // `RegisterClient` + `NameOwnerChanged` pruning sees it, and the snap
    // `hud` D-Bus slot is actually claimed.
    let flags = {
        #[cfg(dev_lab)]
        {
            match mode {
                Mode::Lab | Mode::ServeDbus => gtk::gio::ApplicationFlags::NON_UNIQUE,
                Mode::Hosted(_) => gtk::gio::ApplicationFlags::empty(),
            }
        }
        #[cfg(not(dev_lab))]
        {
            gtk::gio::ApplicationFlags::empty()
        }
    };
    if gtk::init().is_ok() {
        myna_hud::appearance::generic::remember_startup_theme();
        if let Some(host) = host.filter(|host| !host.display_supports()) {
            eprintln!(
                "myna-hud: --host {}: the display cannot host it",
                host.name()
            );
            return glib::ExitCode::new(EXIT_WRONG_SESSION);
        }
    } else {
        log_missing_display();
    }
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build();

    // The GNOME Shell extension stops a renderer it did not spawn (snapd's
    // privileged launcher owns it, and a confined Shell cannot signal
    // across snap labels) by activating this action over the session bus.
    // The action is exported with the application ID's object path.
    let quit = gtk::gio::SimpleAction::new("quit", None);
    {
        let app = app.clone();
        quit.connect_activate(move |_, _| app.quit());
    }
    app.add_action(&quit);

    quit_on_signal();

    let failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let failed_in_activate = std::rc::Rc::clone(&failed);
    let profile = platform.profile;
    app.connect_activate(move |app| match mode {
        Mode::Hosted(host) => {
            if !activate_hosted(app, host, profile) {
                failed_in_activate.set(true);
                app.quit();
            }
        }
        #[cfg(dev_lab)]
        Mode::Lab => activate_lab(app, profile),
        #[cfg(dev_lab)]
        Mode::ServeDbus => activate_serve_dbus(app, profile),
    });

    // Our own argv is already consumed above.
    let code = app.run_with_args::<&str>(&[]);
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        code
    }
}

#[expect(
    clippy::print_stdout,
    reason = "CLI entrypoint prints --help and --version to stdout"
)]
fn parse_mode() -> Result<Mode, String> {
    let mut mode = Mode::Hosted(None);
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--host" => mode = Mode::Hosted(Some(parse_host(arguments.next().as_deref())?)),
            other if other.starts_with("--host=") => {
                mode = Mode::Hosted(Some(parse_host(other.strip_prefix("--host="))?));
            }
            #[cfg(dev_lab)]
            "--lab" => mode = Mode::Lab,
            #[cfg(not(dev_lab))]
            "--lab" => {
                return Err(format!(
                    "myna-hud: --lab requires --features dev-lab (or a debug build)\n\n{USAGE}"
                ));
            }
            #[cfg(dev_lab)]
            "--serve-dbus" => mode = Mode::ServeDbus,
            #[cfg(not(dev_lab))]
            "--serve-dbus" => {
                return Err(format!(
                    "myna-hud: --serve-dbus requires --features dev-lab (or a debug build)\n\n{USAGE}"
                ));
            }
            "--version" => {
                println!("myna-hud {}", env!("MYNA_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("myna-hud: unknown option {other}\n\n{USAGE}")),
        }
    }
    Ok(mode)
}

fn parse_host(value: Option<&str>) -> Result<host::Kind, String> {
    let value = value.ok_or_else(|| format!("myna-hud: --host needs a value\n\n{USAGE}"))?;
    host::Kind::parse(value).ok_or_else(|| format!("myna-hud: unknown host {value}\n\n{USAGE}"))
}

#[cfg(dev_lab)]
const USAGE: &str = "\
Usage: myna-hud [OPTION]

The myna dictation HUD renderer.

  (no option)    consume com.canonical.Myna.Dictation and render the HUD
  --host x11     as above, placing its own window on an X11 window manager
  --host layer-shell
                 as above, as a layer surface on a Wayland compositor
  --lab          development lab: manual controls, no backend
  --serve-dbus   publish a simulated com.canonical.Myna.Dictation
  --version      print the version and exit
  -h, --help     print this help and exit";

#[cfg(not(dev_lab))]
const USAGE: &str = "\
Usage: myna-hud [OPTION]

The myna dictation HUD renderer.

  (no option)    consume com.canonical.Myna.Dictation and render the HUD
  --host x11     as above, placing its own window on an X11 window manager
  --host layer-shell
                 as above, as a layer surface on a Wayland compositor
  --version      print the version and exit
  -h, --help     print this help and exit";

/// The shipping path: render whatever the publisher reports. False when
/// the requested host cannot run.
fn activate_hosted(app: &adw::Application, host: Option<host::Kind>, profile: Profile) -> bool {
    let hud = HudWindow::new(app, profile);
    // Escape is held for the daemon while a dictation is processed, here
    // on X11 and by the shell extension on GNOME.
    let session = myna_platform::Session::detect(&myna_platform::SessionEnv::from_process());
    let escape = std::rc::Rc::new(myna_hud::session_keys::Escape::new(
        myna_hud::session_keys::for_session(profile, session.kind),
        std::sync::Arc::new(myna_hud::session_keys::report_press),
    ));
    hud.set_escape_hint(escape.can_hint(profile));
    if let Some(host) = host {
        if let Err(e) = host.install(&hud) {
            myna_core::info_log!("hud", "--host {}: {e}", host.name());
            return false;
        }
    }
    // Start idle → the window stays UNMAPPED and shows nothing until the
    // first non-idle state maps it, at which point the host adopts it (the
    // host adopts on map, and re-adopts on every subsequent map across the
    // idle unmap/remap cycle). Presenting an empty window at startup would
    // otherwise flash a static, empty pill before the first bus event.
    hud.apply_descriptor(state_to_descriptor(None, ""));

    let (sender, receiver) = async_channel::unbounded::<BusEvent>();
    bus::spawn(sender);
    if myna_hud::clipboard::hosted::owns(profile) {
        myna_hud::clipboard::hosted::spawn();
    }

    // The consumer's rules run on the main thread beside the widgets, so a
    // state change and its redraw can never interleave.
    let hud_for_events = std::rc::Rc::clone(&hud);
    glib::spawn_future_local(async move {
        let mut builder = DictationService::builder();
        // The draft is the host's to draw: GNOME's extension draws its own.
        if host.is_some() {
            let hud = std::rc::Rc::clone(&hud_for_events);
            builder = builder.on_draft_changed(move |text, tail| hud.set_draft(text, tail));
        }
        let mut service = builder
            .on_state_changed({
                let hud = std::rc::Rc::clone(&hud_for_events);
                move |state, status_message| {
                    hud.apply_descriptor(state_to_descriptor(Some(state), status_message));
                }
            })
            .on_level({
                let hud = std::rc::Rc::clone(&hud_for_events);
                move |rms, peak| hud.push_level(rms, peak)
            })
            .on_activity_changed({
                let hud = std::rc::Rc::clone(&hud_for_events);
                let escape = std::rc::Rc::clone(&escape);
                move |activity| {
                    escape.follow(activity.as_ref());
                    hud.set_activity(activity);
                }
            })
            .on_announcement({
                let hud = std::rc::Rc::clone(&hud_for_events);
                move |said| {
                    // GNOME's extension speaks for the desktop, and a
                    // file's own window for a file.
                    if profile != Profile::Gnome && !said.file {
                        hud.announce(&said.text);
                    }
                }
            })
            .on_hud_style_changed({
                let hud = std::rc::Rc::clone(&hud_for_events);
                move |nick| hud.set_hud_style(HudStyle::from_nick(nick))
            })
            .build();
        service.enable();

        while let Ok(event) = receiver.recv().await {
            match event {
                BusEvent::NameAppeared(snapshot) => service.simulate_name_appeared(snapshot),
                BusEvent::NameVanished => service.simulate_name_vanished(),
                BusEvent::Properties(snapshot) => service.simulate_properties_changed(snapshot),
            }
        }
    });
    true
}

/// The development lab: manual controls, no backend.
#[cfg(dev_lab)]
fn activate_lab(app: &adw::Application, profile: Profile) {
    myna_hud::lab::present(app, profile);
}

/// The simulated publisher: the lab, plus a real `com.canonical.Myna.Dictation` on the
/// session bus so the hosted path can be exercised without the daemon.
#[cfg(dev_lab)]
fn activate_serve_dbus(app: &adw::Application, profile: Profile) {
    myna_hud::lab::present_serving(app, profile);
}
