//! The glue: a `GLib` main loop, the bus name watch, the supervised
//! subprocesses (the HUD and the captions window) and the timers, driving
//! one [`Machine`] each.

use std::cell::RefCell;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::glib::prelude::ToVariant;
use gio::glib::{self, ControlFlow};
use myna_platform::session::wayland_socket;
use myna_platform::{Session, SessionEnv, SessionKind};

use super::daemon_yield::{self, Do, Seen, Yield};
use super::launch::{Child, is_executable};
use super::machine::{Action, EXIT_CANNOT_HOST, Event, Machine, Note};
use super::{DAEMON_BUS_NAME, DAEMON_OBJECT_PATH, escape, launch, snapd};

/// How long the pill stays hidden before the HUD quits while snapd holds a
/// refresh back, to be started again when the daemon has something to show
/// (see [`wanted`]).
const IDLE_EXIT_S: &str = "20";

struct Supervisor {
    what: Child,
    machine: Machine,
    kind: SessionKind,
    /// The daemon runs as a snap, which is what snapd can hold a refresh of.
    snap: bool,
    /// The session bus, as of the daemon's name last appearing.
    conn: Option<gio::DBusConnection>,
    child: Option<gio::Subprocess>,
    restart: Option<glib::SourceId>,
    kill: Option<glib::SourceId>,
    started: std::time::Instant,
    quitting: bool,
    /// The daemon owns its bus name, as of the last time that changed.
    daemon_up: bool,
    /// Watches the daemon's properties for work for a HUD that quit idle.
    work: Option<gio::SignalSubscription>,
    /// Escape, held for this child's pill: only the HUD's supervisor has it.
    escape: Option<Rc<escape::Hold>>,
    main_loop: glib::MainLoop,
    /// Every supervisor of this host, this one too: the loop ends when all
    /// of them have.
    all: Rc<RefCell<Vec<Weak<RefCell<Supervisor>>>>>,
}

type Shared = Rc<RefCell<Supervisor>>;

fn log(message: &str) {
    myna_core::info_log!("hud-host", "{message}");
}

fn now_ms(sup: &Supervisor) -> u64 {
    u64::try_from(sup.started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn feed(shared: &Shared, event: Event) {
    let actions = shared.borrow_mut().machine.step(event);
    for action in actions {
        perform(shared, action);
    }
    let sup = shared.borrow();
    let done = |sup: &Supervisor| sup.quitting && !sup.machine.has_child();
    let all_done = sup
        .all
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .all(|other| {
            Rc::ptr_eq(&other, shared) || other.try_borrow().is_ok_and(|other| done(&other))
        });
    if done(&sup) && all_done {
        sup.main_loop.quit();
    }
}

fn perform(shared: &Shared, action: Action) {
    match action {
        // Only a pill is a client of the daemon's: captions only read it.
        Action::Register | Action::Unregister if shared.borrow().what != Child::Hud => {}
        Action::Register => tell_daemon(shared, "RegisterClient"),
        Action::Unregister => tell_daemon(shared, "UnregisterClient"),
        Action::Spawn => spawn(shared),
        Action::Recheck => recheck(shared),
        Action::Aside => aside_after_park(shared),
        Action::Terminate => {
            if let Some(child) = &shared.borrow().child {
                child.send_signal(libc::SIGTERM);
            }
        }
        Action::Kill => {
            if let Some(child) = &shared.borrow().child {
                child.force_exit();
            }
        }
        Action::ArmRestart(ms) => {
            let weak = Rc::downgrade(shared);
            let id = glib::timeout_add_local_once(Duration::from_millis(ms), move || {
                if let Some(shared) = weak.upgrade() {
                    shared.borrow_mut().restart = None;
                    feed(&shared, Event::RestartDue);
                }
            });
            shared.borrow_mut().restart = Some(id);
        }
        Action::CancelRestart => {
            if let Some(id) = shared.borrow_mut().restart.take() {
                id.remove();
            }
        }
        Action::ArmKill(ms) => {
            let weak = Rc::downgrade(shared);
            let id = glib::timeout_add_local_once(Duration::from_millis(ms), move || {
                if let Some(shared) = weak.upgrade() {
                    shared.borrow_mut().kill = None;
                    feed(&shared, Event::KillDue);
                }
            });
            shared.borrow_mut().kill = Some(id);
        }
        Action::CancelKill => {
            if let Some(id) = shared.borrow_mut().kill.take() {
                id.remove();
            }
        }
        Action::Log(Note::CannotHost) => {
            let what = shared.borrow().what.name();
            log(&format!(
                "{what} exited {EXIT_CANNOT_HOST}: this session cannot host it; not starting it again"
            ));
        }
        Action::Log(Note::Dormant) => {
            let what = shared.borrow().what.name();
            log(&format!(
                "{what} keeps failing; giving up until the daemon restarts"
            ));
        }
    }
}

/// Say it to the daemon and wait for its answer: the registration must be on
/// the daemon's books before the HUD starts, and the host may be exiting. The
/// daemon has just appeared (or we are leaving), so the call returns at once;
/// the limit only bounds a wedged daemon, and a failure costs nothing but the
/// early registration, since the HUD registers itself in the end.
fn tell_daemon(shared: &Shared, method: &str) {
    let Some(conn) = shared.borrow().conn.clone() else {
        return;
    };
    let result = conn.call_sync(
        Some(DAEMON_BUS_NAME),
        DAEMON_OBJECT_PATH,
        DAEMON_BUS_NAME,
        method,
        None,
        None,
        gio::DBusCallFlags::NONE,
        2000,
        None::<&gio::Cancellable>,
    );
    if let Err(error) = result {
        log(&format!("{method} failed: {error}"));
    }
}

/// What to run for the daemon that owns the name now: its own answer to how
/// it is packaged decides which binary, so none is chosen before it appears.
fn command(shared: &Shared) -> Result<Vec<String>, String> {
    let (conn, what, kind) = {
        let sup = shared.borrow();
        (sup.conn.clone(), sup.what, sup.kind)
    };
    let packaging = conn.map_or_else(
        || myna_control::daemon_packaging::from_property(None),
        |conn| myna_control::daemon_packaging::read_on(&conn),
    );
    shared.borrow_mut().snap = packaging.kind == myna_core::packaging::Kind::Snap;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_string_lossy().into_owned()));
    launch::argv(
        what,
        kind,
        &packaging,
        |name| std::env::var(name).ok(),
        is_executable,
        exe_dir.as_deref(),
    )
}

fn spawn(shared: &Shared) {
    let command = match command(shared) {
        Ok(command) => command,
        Err(error) => {
            log(&format!(
                "cannot host {}: {error}",
                shared.borrow().what.name()
            ));
            let now = now_ms(&shared.borrow());
            feed(shared, Event::SpawnFailed { now_ms: now });
            return;
        }
    };
    let args: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
    launcher.setenv("GSK_RENDERER", shared.borrow().what.renderer(), false);
    // Only a host that holds Escape says so: the pill hints at a key that works.
    if shared.borrow().escape.is_some() {
        launcher.setenv("MYNA_HUD_ESCAPE", "host", true);
    }
    // Resident, unless snapd holds a refresh back for what runs.
    if shared.borrow().machine.held() {
        launcher.setenv(shared.borrow().what.idle_exit_env(), IDLE_EXIT_S, true);
    }
    match launcher.spawn(&args) {
        Ok(child) => {
            {
                let mut sup = shared.borrow_mut();
                sup.child = Some(child.clone());
            }
            let now = now_ms(&shared.borrow());
            feed(shared, Event::Spawned { now_ms: now });
            let weak = Rc::downgrade(shared);
            child.wait_async(None::<&gio::Cancellable>, move |_| {
                let Some(shared) = weak.upgrade() else { return };
                let code = {
                    let mut sup = shared.borrow_mut();
                    let code = sup
                        .child
                        .take()
                        .filter(gio::Subprocess::has_exited)
                        .map(|child| child.exit_status());
                    (code, now_ms(&sup))
                };
                feed(
                    &shared,
                    Event::Exited {
                        code: code.0,
                        now_ms: code.1,
                    },
                );
            });
        }
        Err(error) => {
            let bin = command.first().map_or("", String::as_str);
            log(&format!("cannot start {bin}: {error}"));
            let now = now_ms(&shared.borrow());
            feed(shared, Event::SpawnFailed { now_ms: now });
        }
    }
}

/// Supervise until SIGTERM/SIGINT; returns the process exit code.
pub fn run() -> i32 {
    let env = SessionEnv::from_process();
    let session = Session::detect(&env);
    let kind = session.kind;
    let main_loop = glib::MainLoop::new(None, false);
    let all: Rc<RefCell<Vec<Weak<RefCell<Supervisor>>>>> = Rc::default();
    let grace = std::env::var("MYNA_HUD_HOST_GRACE_MS")
        .ok()
        .and_then(|ms| ms.parse().ok());
    let mut supervisors: Vec<Shared> = Vec::new();
    let hold = escape::Hold::for_session(&session);
    for what in [Child::Hud, Child::Captions] {
        // A wrong override is a configuration error whichever daemon
        // appears: say so now rather than when the first one does.
        let name = what.override_env();
        if let Some(path) = std::env::var(name)
            .ok()
            .filter(|path| !path.is_empty() && !is_executable(path))
        {
            log(&format!(
                "not hosting {}: {name} is not executable: {path}",
                what.name()
            ));
            continue;
        }
        let shared: Shared = Rc::new(RefCell::new(Supervisor {
            what,
            machine: grace.map_or_else(Machine::new, |ms| Machine::new().with_grace(ms)),
            snap: false,
            kind,
            conn: None,
            child: None,
            restart: None,
            kill: None,
            started: std::time::Instant::now(),
            quitting: false,
            daemon_up: false,
            work: None,
            escape: hold.clone().filter(|_| what == Child::Hud),
            main_loop: main_loop.clone(),
            all: Rc::clone(&all),
        }));
        all.borrow_mut().push(Rc::downgrade(&shared));
        supervisors.push(shared);
    }
    if supervisors.is_empty() {
        return 0;
    }
    let supervisors: Rc<[Shared]> = supervisors.into();

    let (owned, lost) = (Rc::clone(&supervisors), Rc::clone(&supervisors));
    let polled = Rc::clone(&supervisors);
    let _poll = glib::timeout_add_local(snapd::poll(), move || {
        check_held(&polled);
        ControlFlow::Continue
    });
    let _fast = ask_while_aside(&supervisors);
    follow_notices(&supervisors);
    let asked = Rc::clone(&supervisors);
    let (hold_up, hold_down) = (hold.clone(), hold.clone());
    let _watch = gio::bus_watch_name(
        gio::BusType::Session,
        DAEMON_BUS_NAME,
        gio::BusNameWatcherFlags::NONE,
        move |conn, _, _| {
            for shared in owned.iter() {
                if !shared.borrow().quitting {
                    shared.borrow_mut().conn = Some(conn.clone());
                    shared.borrow_mut().daemon_up = true;
                    feed(shared, Event::NameOwned);
                    follow_work(shared, &conn);
                }
            }
            check_held(&asked);
            if let Some(hold) = &hold_up {
                hold.follow(&conn);
            }
        },
        move |_, _| {
            for shared in lost.iter() {
                shared.borrow_mut().daemon_up = false;
                shared.borrow_mut().work.take();
                feed(shared, Event::NameLost);
            }
            if let Some(hold) = &hold_down {
                hold.forget();
            }
        },
    );

    for signal in [libc::SIGTERM, libc::SIGINT] {
        let supervisors = Rc::clone(&supervisors);
        let hold = hold.clone();
        glib::unix_signal_add_local(signal, move || {
            if let Some(hold) = &hold {
                hold.release();
            }
            end(&supervisors);
            ControlFlow::Break
        });
    }
    let env = Rc::new(env);
    watch_display(&supervisors, Display::connect(kind, &env), kind, &env);
    main_loop.run();
    0
}

/// Whether the daemon's properties, as changed or as read, say `what` has
/// something to show: for the pill a state other than idle or an activity,
/// for the captions a setup with captions on screen.
fn wanted(what: Child, props: &glib::VariantDict) -> bool {
    let text = |name| props.lookup::<String>(name).ok().flatten();
    match what {
        Child::Hud => {
            text("State").is_some_and(|state| state != "idle")
                || text("Activity")
                    .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
                    .is_some_and(|a| a.get("kind").is_some_and(serde_json::Value::is_string))
        }
        Child::Captions => text("Captions")
            .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(&json).ok())
            .is_some_and(|boxes| {
                boxes
                    .iter()
                    .any(|b| b.get("overlay").and_then(serde_json::Value::as_bool) != Some(false))
            }),
    }
}

/// Feed [`Event::Wanted`] whenever the daemon's properties change to want
/// what `shared` runs, for a child that quit idle and waits to be started.
fn follow_work(shared: &Shared, conn: &gio::DBusConnection) {
    let weak = Rc::downgrade(shared);
    let id = conn.subscribe_to_signal(
        Some(DAEMON_BUS_NAME),
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        Some(DAEMON_OBJECT_PATH),
        Some(escape::INTERFACE),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some(shared) = weak.upgrade() else { return };
            let Some((_, changed, _)) = signal
                .parameters
                .get::<(String, glib::VariantDict, Vec<String>)>()
            else {
                return;
            };
            let what = shared.borrow().what;
            if wanted(what, &changed) {
                feed(&shared, Event::Wanted);
            } else if shared.borrow().machine.held() {
                quiet_check(&shared);
            }
        },
    );
    shared.borrow_mut().work = Some(id);
}

/// With a refresh held, read what the daemon wants and send a resident child
/// away if it wants nothing of it.
fn quiet_check(shared: &Shared) {
    read_wants(shared, |shared, wants| {
        if !wants {
            feed(shared, Event::Quiet);
        }
    });
}

/// Read the daemon's properties and say whether they want what `shared` runs.
fn read_wants(shared: &Shared, then: impl Fn(&Shared, bool) + 'static) {
    let Some(conn) = shared.borrow().conn.clone() else {
        return;
    };
    let weak = Rc::downgrade(shared);
    conn.call(
        Some(DAEMON_BUS_NAME),
        DAEMON_OBJECT_PATH,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        Some(&(escape::INTERFACE,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
        move |reply| {
            let Some(shared) = weak.upgrade() else { return };
            let Some((all,)) = reply.ok().and_then(|r| r.get::<(glib::VariantDict,)>()) else {
                return;
            };
            let what = shared.borrow().what;
            then(&shared, wanted(what, &all));
        },
    );
}

/// A child just quit idle: read what the daemon wants now, since a change
/// between its decision and its exit came while nothing was listening.
fn recheck(shared: &Shared) {
    read_wants(shared, |shared, wants| {
        if wants {
            feed(shared, Event::Wanted);
        }
    });
}

thread_local! {
    /// The daemon stepping aside for a held refresh, and the host's clock.
    static ASIDE: RefCell<(Yield, std::time::Instant)> =
        RefCell::new((Yield::new(), std::time::Instant::now()));
}

/// A child parked: the daemon may now be the last thing in snapd's way, and
/// the next poll can be minutes off.
fn aside_after_park(shared: &Shared) {
    let all: Vec<Shared> = shared
        .borrow()
        .all
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    step_aside(&all, ASIDE.with(|a| a.borrow().0.last_held()));
}

/// Say to every supervisor whether snapd holds a refresh of the snap back, as
/// far as its daemon is the snap's.
fn tell_held(supervisors: &[Shared], held: bool) {
    ASIDE.with(|a| a.borrow_mut().0.heard(held));
    for shared in supervisors {
        let held = held && shared.borrow().snap;
        feed(shared, Event::RefreshHeld(held));
        if held {
            quiet_check(shared);
        }
    }
    step_aside(supervisors, held);
}

/// Stop the daemon once nothing else of the snap runs and snapd holds a
/// refresh back, and start it again when no refresh comes (see
/// [`daemon_yield`]).
fn step_aside(supervisors: &[Shared], held: bool) {
    let seen: Vec<Seen> = supervisors
        .iter()
        .map(|s| {
            let s = s.borrow();
            Seen {
                snap: s.snap,
                parked: s.machine.parked(),
                daemon_up: s.daemon_up,
            }
        })
        .collect();
    let input = daemon_yield::input(&seen, held, daemon_yield::Others::look(held));
    let act = ASIDE.with(|a| {
        let (state, start) = &mut *a.borrow_mut();
        state.decide(start.elapsed(), input)
    });
    match act {
        Some(Do::Stop) => {
            let Some(hud) = supervisors.iter().find(|s| s.borrow().what == Child::Hud) else {
                ASIDE.with(|a| a.borrow_mut().0.cancel());
                return;
            };
            read_wants(hud, |_, wants| {
                if wants {
                    ASIDE.with(|a| a.borrow_mut().0.cancel());
                } else {
                    systemctl("stop");
                }
            });
        }
        Some(Do::Start) => systemctl("start"),
        None => {}
    }
}

/// Ask snapd often while the daemon is stepped aside, to see the hold end.
fn ask_while_aside(supervisors: &Rc<[Shared]>) -> glib::SourceId {
    let supervisors = Rc::clone(supervisors);
    glib::timeout_add_local(daemon_yield::FAST_POLL, move || {
        if ASIDE.with(|a| a.borrow().0.aside()) {
            check_held(&supervisors);
        }
        ControlFlow::Continue
    })
}

/// `systemctl --user VERB` on the daemon's unit, off the main loop.
fn systemctl(verb: &'static str) {
    log(&format!(
        "{verb} {} for the held refresh",
        daemon_yield::UNIT
    ));
    glib::spawn_future_local(async move {
        let ok = gio::spawn_blocking(move || {
            std::process::Command::new("systemctl")
                .args(["--user", verb, daemon_yield::UNIT])
                .status()
                .is_ok_and(|s| s.success())
        })
        .await
        .unwrap_or(false);
        if !ok {
            log(&format!(
                "systemctl --user {verb} {} failed",
                daemon_yield::UNIT
            ));
        }
    });
}

/// Ask snapd, off the main loop, and tell the supervisors what it says.
fn check_held(supervisors: &Rc<[Shared]>) {
    if !watching_snapd() {
        return;
    }
    let supervisors = Rc::clone(supervisors);
    glib::spawn_future_local(async move {
        let socket = snapd::socket();
        let held = gio::spawn_blocking(move || snapd::query(&socket, snapd::SNAP))
            .await
            .unwrap_or(false);
        tell_held(&supervisors, held);
    });
}

/// How long one wait for a notice lasts before the next begins.
const NOTICE_WAIT: Duration = Duration::from_secs(30);

/// Ask snapd the moment it records that it holds a refresh back, not at the
/// next poll: the poll is five minutes. A wait that fails (snapd restarting,
/// absent, or one that does not know notices) is repeated after a rest that
/// grows to the poll, so a restart costs seconds and a missing snapd hardly
/// anything.
fn follow_notices(supervisors: &Rc<[Shared]>) {
    let supervisors = Rc::clone(supervisors);
    glib::spawn_future_local(async move {
        let (mut after, mut failures): (Option<String>, u32) = (None, 0);
        loop {
            // A native install has no snap to ask about: nothing connects there.
            if !watching_snapd() {
                glib::timeout_future(GATE_RECHECK).await;
                continue;
            }
            let (socket, seen) = (snapd::socket(), after.clone());
            let began = std::time::Instant::now();
            let notice = gio::spawn_blocking(move || {
                snapd::wait_inhibit_notice(&socket, seen.as_deref(), NOTICE_WAIT)
            })
            .await
            .unwrap_or(snapd::Notice::Unavailable);
            let step = after_notice(notice, began.elapsed(), failures, snapd::poll());
            if step.next.is_some() {
                after = step.next;
            }
            failures = step.failures;
            if step.ask {
                check_held(&supervisors);
            }
            if let Some(rest) = step.rest {
                glib::timeout_future(rest).await;
            }
        }
    });
}

/// How soon the wait looks again whether the daemon has become a snap's.
const GATE_RECHECK: Duration = Duration::from_secs(5);

/// Whether snapd is worth asking: the myna snap is installed, or a test
/// names a stand-in snapd.
fn watching_snapd() -> bool {
    asks_snapd(snapd::named(), snapd::installed())
}

fn asks_snapd(named: bool, installed: bool) -> bool {
    named || installed
}

/// What one wait for a notice leads to.
#[derive(Debug, PartialEq, Eq)]
struct Step {
    /// The time to wait after next, when there is a new one.
    next: Option<String>,
    /// Whether to ask snapd about the snap now.
    ask: bool,
    /// How long to rest before the next wait, if it failed.
    rest: Option<Duration>,
    /// Failed waits in a row.
    failures: u32,
}

fn after_notice(notice: snapd::Notice, took: Duration, failures: u32, cap: Duration) -> Step {
    let failed = match notice {
        snapd::Notice::Unavailable => true,
        snapd::Notice::Quiet => took < Duration::from_secs(1),
        snapd::Notice::At(_) => false,
    };
    let rest = failed.then(|| {
        Duration::from_secs(5)
            .saturating_mul(1 << failures.min(10))
            .min(cap)
    });
    Step {
        ask: matches!(notice, snapd::Notice::At(_)),
        next: match notice {
            snapd::Notice::At(at) => Some(at),
            snapd::Notice::Quiet | snapd::Notice::Unavailable => None,
        },
        rest,
        failures: if failed { failures + 1 } else { 0 },
    }
}

/// Stop what the host runs and leave.
fn end(supervisors: &[Shared]) {
    for shared in supervisors {
        shared.borrow_mut().quitting = true;
        feed(shared, Event::Shutdown);
    }
}

/// The session's display server, held only to learn when it goes.
enum Display {
    X11(Box<x11rb::rust_connection::RustConnection>),
    Wayland(UnixStream),
}

impl Display {
    /// The display the HUD will be hosted on; None when there is none.
    fn connect(kind: SessionKind, env: &SessionEnv) -> Option<Self> {
        match kind {
            SessionKind::Wayland => {
                let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
                let socket =
                    wayland_socket(env.wayland_display.as_deref()?, runtime_dir.as_deref())?;
                let stream = UnixStream::connect(socket).ok()?;
                stream.set_nonblocking(true).ok()?;
                Some(Self::Wayland(stream))
            }
            SessionKind::X11 | SessionKind::Unknown => {
                x11rb::rust_connection::RustConnection::connect(None)
                    .ok()
                    .map(|(conn, _)| Self::X11(Box::new(conn)))
            }
        }
    }

    fn fd(&self) -> RawFd {
        match self {
            Self::X11(conn) => conn.stream().as_raw_fd(),
            Self::Wayland(stream) => stream.as_raw_fd(),
        }
    }

    /// Whether what made the connection readable is its close. Nothing is
    /// asked of the server, so all it can say is goodbye.
    fn closed(&self) -> bool {
        use x11rb::connection::Connection;
        match self {
            Self::X11(conn) => conn.poll_for_event().is_err(),
            Self::Wayland(stream) => match (&mut &*stream).read(&mut [0; 64]) {
                Ok(0) => true,
                Ok(_) => false,
                Err(error) => error.kind() != std::io::ErrorKind::WouldBlock,
            },
        }
    }
}

/// How long the host waits for a display that went away to come back
/// (`MYNA_HUD_HOST_DISPLAY_WAIT_MS` overrides it), and how often it looks.
const DISPLAY_RETURN_LIMIT: Duration = Duration::from_secs(30);
const DISPLAY_RETURN_POLL: Duration = Duration::from_millis(250);

fn display_wait() -> Duration {
    std::env::var("MYNA_HUD_HOST_DISPLAY_WAIT_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(DISPLAY_RETURN_LIMIT, Duration::from_millis)
}

/// The logind session this host belongs to, read once while its display is
/// still there: `XDG_SESSION_ID`, which a host started inside the session
/// has, else the one logind names the user's graphical session
/// (`DISPLAY=` in `/run/systemd/users/UID`), for a host started outside it by
/// a service or a script. (`MYNA_HUD_HOST_USERS` stands in for that
/// directory.)
fn own_session() -> Option<&'static str> {
    static ID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        if let Some(id) = std::env::var("XDG_SESSION_ID")
            .ok()
            .filter(|id| !id.is_empty())
        {
            return Some(id);
        }
        let dir = std::env::var_os("MYNA_HUD_HOST_USERS")
            .map_or_else(|| PathBuf::from("/run/systemd/users"), PathBuf::from);
        let uid = std::fs::metadata("/proc/self").ok()?.uid();
        let user = std::fs::read_to_string(dir.join(uid.to_string())).ok()?;
        user.lines()
            .find_map(|line| line.strip_prefix("DISPLAY="))
            .map(str::to_owned)
    })
    .as_deref()
}

/// Whether logind says this session is over: its state file is gone or says
/// it is closing. A compositor that crashed leaves the session active; a
/// logout does not, and the host need not wait out the display's return.
/// (`MYNA_HUD_HOST_SESSIONS` stands in for `/run/systemd/sessions`.)
fn session_over() -> bool {
    let Some(id) = own_session() else {
        return false;
    };
    let dir = std::env::var_os("MYNA_HUD_HOST_SESSIONS")
        .map_or_else(|| PathBuf::from("/run/systemd/sessions"), PathBuf::from);
    match std::fs::read_to_string(dir.join(id)) {
        Ok(state) => state.lines().any(|line| line == "STATE=closing"),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Follow the session's display. When it goes the HUD and the captions
/// window go with it; a compositor that crashed is started again within
/// seconds and gets them back, while a logout leaves the lingering user
/// manager and its bus running, so the bus name never says the session is
/// over and the host would outlive it: it leaves when logind says the
/// session is closing, or once the display has not returned in time.
fn watch_display(
    supervisors: &Rc<[Shared]>,
    display: Option<Display>,
    kind: SessionKind,
    env: &Rc<SessionEnv>,
) {
    let Some(display) = display else {
        return;
    };
    own_session();
    let (supervisors, env) = (Rc::clone(supervisors), Rc::clone(env));
    glib::source::unix_fd_add_local(
        display.fd(),
        glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
        move |_, condition| {
            if condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR)
                || display.closed()
            {
                log("the display is gone; waiting for it to return");
                for shared in supervisors.iter() {
                    feed(shared, Event::Shutdown);
                }
                await_display(&supervisors, kind, &env, display_wait());
                return ControlFlow::Break;
            }
            ControlFlow::Continue
        },
    );
}

/// Look for the display every [`DISPLAY_RETURN_POLL`]: back, the daemon's
/// clients are asked for again; not within `left`, the session has ended.
fn await_display(
    supervisors: &Rc<[Shared]>,
    kind: SessionKind,
    env: &Rc<SessionEnv>,
    left: Duration,
) {
    let (supervisors, env) = (Rc::clone(supervisors), Rc::clone(env));
    glib::timeout_add_local_once(DISPLAY_RETURN_POLL, move || {
        if let Some(display) = Display::connect(kind, &env) {
            log("the display is back");
            watch_display(&supervisors, Some(display), kind, &env);
            for shared in supervisors.iter() {
                if shared.borrow().daemon_up && !shared.borrow().quitting {
                    feed(shared, Event::NameOwned);
                }
            }
        } else if session_over() {
            log("the session has ended: logind says it is closing");
            end(&supervisors);
        } else if let Some(left) = left.checked_sub(DISPLAY_RETURN_POLL) {
            await_display(&supervisors, kind, &env, left);
        } else {
            log("the display did not return; the session has ended");
            end(&supervisors);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, &str)]) -> glib::VariantDict {
        let dict = glib::VariantDict::new(None);
        for (name, value) in pairs {
            dict.insert_value(name, &value.to_variant());
        }
        dict
    }

    #[test]
    fn the_pill_is_wanted_by_a_state_or_an_activity() {
        assert!(!wanted(Child::Hud, &props(&[])));
        assert!(!wanted(Child::Hud, &props(&[("State", "idle")])));
        assert!(wanted(Child::Hud, &props(&[("State", "recording")])));
        assert!(wanted(
            Child::Hud,
            &props(&[("Activity", r#"{"kind":"download"}"#)])
        ));
        assert!(!wanted(Child::Hud, &props(&[("Activity", "{}")])));
        assert!(!wanted(Child::Hud, &props(&[("Activity", "not json")])));
    }

    #[test]
    fn snapd_is_asked_only_for_an_installed_snap_or_a_named_stand_in() {
        assert!(!asks_snapd(false, false));
        assert!(asks_snapd(false, true));
        assert!(asks_snapd(true, false));
    }

    #[test]
    fn a_notice_asks_at_once_and_a_failed_wait_rests_longer_each_time() {
        let (slow, cap) = (Duration::from_secs(30), Duration::from_secs(300));
        let got = after_notice(snapd::Notice::At("t".into()), Duration::ZERO, 3, cap);
        assert_eq!(
            got,
            Step {
                next: Some("t".into()),
                ask: true,
                rest: None,
                failures: 0
            }
        );
        let quiet = after_notice(snapd::Notice::Quiet, slow, 2, cap);
        assert_eq!((quiet.ask, quiet.rest, quiet.failures), (false, None, 0));
        let rests: Vec<_> = (0..8)
            .map(|n| after_notice(snapd::Notice::Unavailable, slow, n, cap).rest)
            .collect();
        let secs = |s| Some(Duration::from_secs(s));
        assert_eq!(
            rests,
            [
                secs(5),
                secs(10),
                secs(20),
                secs(40),
                secs(80),
                secs(160),
                secs(300),
                secs(300)
            ]
        );
        let fast = after_notice(snapd::Notice::Quiet, Duration::ZERO, 0, cap);
        assert_eq!((fast.rest, fast.failures), (secs(5), 1));
    }

    #[test]
    fn captions_are_wanted_by_a_box_that_is_not_switched_off() {
        assert!(!wanted(Child::Captions, &props(&[])));
        assert!(!wanted(Child::Captions, &props(&[("Captions", "[]")])));
        assert!(!wanted(Child::Captions, &props(&[("Captions", "oops")])));
        assert!(!wanted(
            Child::Captions,
            &props(&[("Captions", r#"[{"overlay":false}]"#)])
        ));
        assert!(wanted(
            Child::Captions,
            &props(&[("Captions", r#"[{"overlay":false},{"id":"a"}]"#)])
        ));
        assert!(!wanted(Child::Captions, &props(&[("State", "recording")])));
    }
}
