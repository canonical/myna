//! Where no desktop shell draws the captions (GNOME's `myna-shell` does),
//! the window hosts itself, as `--host` names: a `zwlr_layer_shell_v1`
//! surface on Wayland compositors that offer it (`KWin`), or an X11 window
//! with the window manager's keep-above and no-focus hints (xfwm4).
//!
//! Either way the captions stay above other windows, never take focus when
//! they show, and keep their place and size across hiding and restarts.
//! A layer surface cannot be moved or resized by the compositor, so there
//! the window moves itself; on X11 the window manager does it.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gdk4_x11 as gdkx11;
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, PropMode,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// The window's size before anyone resized it.
pub(crate) const DEFAULT_SIZE: (i32, i32) = (720, 162);
/// How far above the bottom of the screen the window starts.
const DEFAULT_BOTTOM_GAP: i32 = 160;
/// The space between boxes first stacked.
const BOX_GAP: i32 = 8;

/// A host the captions can be, by its `--host` name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    X11,
    LayerShell,
}

impl Kind {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "x11" => Some(Self::X11),
            "layer-shell" => Some(Self::LayerShell),
            _ => None,
        }
    }

    /// The GDK backend the host needs.
    pub(crate) fn backend(self) -> &'static str {
        match self {
            Self::X11 => "x11",
            Self::LayerShell => "wayland",
        }
    }

    /// Whether the display GTK opened can host the captions. Needs GTK up.
    pub(crate) fn display_supports(self) -> bool {
        match self {
            Self::X11 => gdk::Display::default().is_some_and(|d| d.is::<gdkx11::X11Display>()),
            Self::LayerShell => gtk4_layer_shell::is_supported(),
        }
    }
}

/// Where the window is and how big, in the screen's pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Place {
    /// As written down: four numbers.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut numbers = text.split_whitespace().map(str::parse::<i32>);
        let mut next = || numbers.next()?.ok();
        let place = Self {
            x: next()?,
            y: next()?,
            width: next()?,
            height: next()?,
        };
        (place.width > 0 && place.height > 0).then_some(place)
    }

    pub(crate) fn line(self) -> String {
        format!("{} {} {} {}\n", self.x, self.y, self.width, self.height)
    }

    /// Raised by `slot` boxes' heights, so boxes first shown together do not
    /// lie on one another.
    pub(crate) fn stacked(self, slot: usize, screen: (i32, i32)) -> Self {
        let rise = i32::try_from(slot).unwrap_or(0) * (self.height + BOX_GAP);
        self.moved_by(0, -rise, screen)
    }

    /// Bottom centre of a `screen` wide and high.
    pub(crate) fn default_on(screen: (i32, i32)) -> Self {
        let (width, height) = DEFAULT_SIZE;
        Self {
            x: (screen.0 - width).max(0) / 2,
            y: (screen.1 - height - DEFAULT_BOTTOM_GAP).max(0),
            width,
            height,
        }
    }

    /// Moved by (`dx`, `dy`), kept on a `screen` wide and high.
    pub(crate) fn moved_by(self, dx: i32, dy: i32, screen: (i32, i32)) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
        .within(screen)
    }

    /// Sized `width` by `height`, no smaller than a line of words and the
    /// strip, kept on a `screen` wide and high.
    pub(crate) fn sized(self, width: i32, height: i32, screen: (i32, i32)) -> Self {
        Self {
            width: width.max(MIN_SIZE.0),
            height: height.max(MIN_SIZE.1),
            ..self
        }
        .within(screen)
    }

    /// Kept on a `screen` wide and high: no wider or taller than it, and at
    /// least a corner of it on it.
    pub(crate) fn within(self, screen: (i32, i32)) -> Self {
        let width = self.width.clamp(1, screen.0.max(1));
        let height = self.height.clamp(1, screen.1.max(1));
        Self {
            x: self.x.clamp(0, (screen.0 - width).max(0)),
            y: self.y.clamp(0, (screen.1 - height).max(0)),
            width,
            height,
        }
    }
}

/// Where the place of the box of setup `id` is written down between runs.
fn place_file(id: &str) -> PathBuf {
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    glib::user_config_dir()
        .join("myna")
        .join(format!("captions-window-{safe}"))
}

/// Where the one window's place was kept before each setup had its own.
fn shared_place_file() -> PathBuf {
    glib::user_config_dir().join("myna").join("captions-window")
}

fn saved_place(path: &std::path::Path) -> Option<Place> {
    Place::parse(&std::fs::read_to_string(path).ok()?)
}

fn save_place(path: &std::path::Path, place: Place) {
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, place.line()));
    if let Err(e) = written {
        myna_core::info_log!("captions", "cannot keep the window's place: {e}");
    }
}

/// The screen the window starts on: the first monitor.
fn screen() -> Option<(gdk::Monitor, (i32, i32))> {
    let monitor = gdk::Display::default()?
        .monitors()
        .item(0)?
        .downcast::<gdk::Monitor>()
        .ok()?;
    let geometry = monitor.geometry();
    Some((monitor, (geometry.width(), geometry.height())))
}

/// The host of one window.
pub(crate) enum Host {
    X11(Rc<X11>),
    LayerShell(Rc<LayerSurface>),
}

impl Host {
    /// Take over the box of setup `id` before it is first shown; the first
    /// time, `slot` boxes are above it.
    pub(crate) fn install(kind: Kind, window: &gtk::Window, id: &str, slot: usize) -> Self {
        let file = place_file(id);
        let first = if file.exists() {
            None
        } else {
            saved_place(&shared_place_file())
        };
        Self::install_keeping(kind, window, file, first, slot)
    }

    /// As `install`, with the place kept in `file`, starting from `first`
    /// when none is kept there.
    fn install_keeping(
        kind: Kind,
        window: &gtk::Window,
        file: PathBuf,
        first: Option<Place>,
        slot: usize,
    ) -> Self {
        let (monitor, size) = screen().map_or((None, (1280, 800)), |(m, s)| (Some(m), s));
        let place = saved_place(&file)
            .unwrap_or_else(|| {
                first
                    .unwrap_or_else(|| Place::default_on(size))
                    .stacked(slot, size)
            })
            .within(size);
        let host = match kind {
            Kind::X11 => Self::X11(X11::install(window, place)),
            Kind::LayerShell => Self::LayerShell(LayerSurface::install(window, monitor, place)),
        };
        host.keep_place(window, file);
        host
    }

    /// The window moves itself by (`dx`, `dy`).
    pub(crate) fn mover(&self) -> Rc<dyn Fn(i32, i32)> {
        match self {
            Self::X11(x11) => {
                let x11 = Rc::clone(x11);
                Rc::new(move |dx, dy| x11.move_by(dx, dy))
            }
            Self::LayerShell(layer) => {
                let layer = Rc::clone(layer);
                Rc::new(move |dx, dy| layer.move_by(dx, dy))
            }
        }
    }

    /// The window resizes itself to (`width`, `height`).
    pub(crate) fn resizer(&self) -> Rc<dyn Fn(i32, i32)> {
        match self {
            Self::X11(x11) => {
                let x11 = Rc::clone(x11);
                Rc::new(move |width, height| x11.resize(width, height))
            }
            Self::LayerShell(layer) => {
                let layer = Rc::clone(layer);
                Rc::new(move |width, height| layer.resize(width, height))
            }
        }
    }

    /// Let the keyboard in (renaming a speaker), or keep it out.
    pub(crate) fn take_keys(&self, on: bool) {
        match self {
            Self::X11(x11) => x11.take_keys(on),
            Self::LayerShell(layer) => layer.take_keys(on),
        }
    }

    fn place(&self) -> Place {
        match self {
            Self::X11(x11) => x11.place.get(),
            Self::LayerShell(layer) => layer.place.get(),
        }
    }

    /// Write the place down whenever it changed, while the window shows.
    fn keep_place(&self, window: &gtk::Window, file: PathBuf) {
        let host = match self {
            Self::X11(x11) => Self::X11(Rc::clone(x11)),
            Self::LayerShell(layer) => Self::LayerShell(Rc::clone(layer)),
        };
        let kept = Cell::new(saved_place(&file));
        let window = window.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let Some(window) = window.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let place = host.place();
            if window.is_mapped() && kept.get() != Some(place) {
                save_place(&file, place);
                kept.set(Some(place));
            }
            glib::ControlFlow::Continue
        });
    }
}

/// A layer surface on the overlay layer, anchored to the top left corner of
/// its monitor; its margins are its place.
pub(crate) struct LayerSurface {
    window: glib::WeakRef<gtk::Window>,
    place: Cell<Place>,
    screen: (i32, i32),
}

impl LayerSurface {
    fn install(window: &gtk::Window, monitor: Option<gdk::Monitor>, place: Place) -> Rc<Self> {
        window.init_layer_shell();
        window.set_namespace(Some("myna-captions"));
        window.set_layer(Layer::Overlay);
        window.set_monitor(monitor.as_ref());
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        let screen = monitor.map_or((place.x + place.width, place.y + place.height), |m| {
            (m.geometry().width(), m.geometry().height())
        });
        let layer = Rc::new(Self {
            window: window.downgrade(),
            place: Cell::new(place),
            screen,
        });
        layer.apply();
        layer
    }

    fn apply(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let place = self.place.get();
        window.set_margin(Edge::Left, place.x);
        window.set_margin(Edge::Top, place.y);
        window.set_default_size(place.width, place.height);
        window.set_size_request(place.width, place.height);
    }

    fn move_by(&self, dx: i32, dy: i32) {
        self.place
            .set(self.place.get().moved_by(dx, dy, self.screen));
        self.apply();
    }

    fn resize(&self, width: i32, height: i32) {
        self.place
            .set(self.place.get().sized(width, height, self.screen));
        self.apply();
    }

    fn take_keys(&self, on: bool) {
        if let Some(window) = self.window.upgrade() {
            window.set_keyboard_mode(if on {
                KeyboardMode::OnDemand
            } else {
                KeyboardMode::None
            });
        }
    }
}

/// The smallest a resize makes the window: a line of words and the strip.
const MIN_SIZE: (i32, i32) = (200, 80);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_TAKE_FOCUS,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_STICKY,
        _NET_ACTIVE_WINDOW,
    }
}

/// `WM_HINTS` `InputHint` flag.
const INPUT_HINT: u32 = 1;
/// `_NET_WM_STATE` client message action.
const STATE_ADD: u32 = 1;
/// EWMH source indication: a normal application.
const SOURCE_APPLICATION: u32 = 1;

/// An X11 window kept above the others and refusing focus, on its own
/// connection: GDK4 has no API for either.
pub(crate) struct X11 {
    conn: Option<(RustConnection, Atoms, u32)>,
    window: glib::WeakRef<gtk::Window>,
    /// Where it goes every time it maps: the window manager would place it
    /// anew.
    place: Cell<Place>,
    screen: (i32, i32),
    /// The window that had focus before a rename took it.
    before: Cell<Option<u32>>,
}

impl X11 {
    fn install(window: &gtk::Window, place: Place) -> Rc<Self> {
        window.set_default_size(place.width, place.height);
        let conn = x11rb::connect(None).ok().and_then(|(conn, screen)| {
            let atoms = Atoms::new(&conn).ok()?.reply().ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            Some((conn, atoms, root))
        });
        let x11 = Rc::new(Self {
            conn,
            window: window.downgrade(),
            place: Cell::new(place),
            screen: screen().map_or((place.x + place.width, place.y + place.height), |s| s.1),
            before: Cell::new(None),
        });
        let weak = Rc::downgrade(&x11);
        window.connect_realize(move |window| {
            if let Some(surface) = window
                .surface()
                .and_then(|s| s.downcast::<gdkx11::X11Surface>().ok())
            {
                surface.set_skip_taskbar_hint(true);
                surface.set_skip_pager_hint(true);
                // Focus-stealing prevention: it never asked for focus.
                surface.set_user_time(0);
            }
            // Before the first map as well: the window manager decides then.
            if let Some(x11) = weak.upgrade()
                && let Err(e) = x11.refuse_focus()
            {
                myna_core::info_log!("captions", "cannot refuse focus: {e}");
            }
        });
        // GDK rewrites WM_HINTS and _NET_WM_STATE on every map.
        let weak = Rc::downgrade(&x11);
        window.connect_map(move |_| {
            if let Some(x11) = weak.upgrade()
                && let Err(e) = x11.after_map()
            {
                myna_core::info_log!("captions", "cannot keep the window above: {e}");
            }
        });
        x11
    }

    fn xid(&self) -> Option<u32> {
        let surface = self.window.upgrade()?.surface()?;
        let xid = surface.downcast::<gdkx11::X11Surface>().ok()?.xid();
        u32::try_from(xid).ok()
    }

    fn after_map(&self) -> Result<(), Box<dyn std::error::Error>> {
        let (Some((conn, atoms, root)), Some(xid)) = (&self.conn, self.xid()) else {
            return Ok(());
        };
        self.configure()?;
        self.refuse_focus()?;
        let state = ClientMessageEvent::new(
            32,
            xid,
            atoms._NET_WM_STATE,
            [
                STATE_ADD,
                atoms._NET_WM_STATE_ABOVE,
                atoms._NET_WM_STATE_STICKY,
                SOURCE_APPLICATION,
                0,
            ],
        );
        conn.send_event(
            false,
            *root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            state,
        )?;
        conn.flush()?;
        Ok(())
    }

    /// Move and size the window as its place says.
    fn configure(&self) -> Result<(), Box<dyn std::error::Error>> {
        let (Some((conn, ..)), Some(xid)) = (&self.conn, self.xid()) else {
            return Ok(());
        };
        let place = self.place.get();
        let (width, height) = (
            u32::try_from(place.width).unwrap_or(1),
            u32::try_from(place.height).unwrap_or(1),
        );
        conn.configure_window(
            xid,
            &ConfigureWindowAux::new()
                .x(place.x)
                .y(place.y)
                .width(width)
                .height(height),
        )?;
        conn.flush()?;
        Ok(())
    }

    fn change(&self, place: Place) {
        self.place.set(place);
        if let Err(e) = self.configure() {
            myna_core::info_log!("captions", "cannot move the window: {e}");
        }
    }

    fn move_by(&self, dx: i32, dy: i32) {
        self.change(self.place.get().moved_by(dx, dy, self.screen));
    }

    fn resize(&self, width: i32, height: i32) {
        self.change(self.place.get().sized(width, height, self.screen));
    }

    /// No focus from the window manager: input refused in `WM_HINTS`, and no
    /// `WM_TAKE_FOCUS`, which would make it focusable whatever they say.
    fn refuse_focus(&self) -> Result<(), Box<dyn std::error::Error>> {
        let (Some((conn, atoms, _)), Some(xid)) = (&self.conn, self.xid()) else {
            return Ok(());
        };
        self.input_hint(false)?;
        let protocols = conn
            .get_property(false, xid, atoms.WM_PROTOCOLS, AtomEnum::ATOM, 0, 32)?
            .reply()?;
        let kept: Vec<u32> = protocols
            .value32()
            .into_iter()
            .flatten()
            .filter(|&atom| atom != atoms.WM_TAKE_FOCUS)
            .collect();
        conn.change_property32(
            PropMode::REPLACE,
            xid,
            atoms.WM_PROTOCOLS,
            AtomEnum::ATOM,
            &kept,
        )?;
        conn.flush()?;
        Ok(())
    }

    /// `WM_HINTS` with the input field `input`, the rest kept.
    fn input_hint(&self, input: bool) -> Result<(), Box<dyn std::error::Error>> {
        let (Some((conn, ..)), Some(xid)) = (&self.conn, self.xid()) else {
            return Ok(());
        };
        let hints = conn
            .get_property(false, xid, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, 0, 9)?
            .reply()?;
        let mut hints: Vec<u32> = hints.value32().into_iter().flatten().collect();
        hints.resize(hints.len().max(9), 0);
        if let [flags, field, ..] = hints.as_mut_slice() {
            *flags |= INPUT_HINT;
            *field = u32::from(input);
        }
        conn.change_property32(
            PropMode::REPLACE,
            xid,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            &hints,
        )?;
        conn.flush()?;
        Ok(())
    }

    /// The window with focus now.
    fn active(&self) -> Option<u32> {
        let (conn, atoms, root) = self.conn.as_ref()?;
        let reply = conn
            .get_property(
                false,
                *root,
                atoms._NET_ACTIVE_WINDOW,
                AtomEnum::WINDOW,
                0,
                1,
            )
            .ok()?
            .reply()
            .ok()?;
        reply.value32()?.next().filter(|&w| w != 0)
    }

    /// Ask the window manager to give `window` focus.
    fn activate(&self, window: u32) -> Result<(), Box<dyn std::error::Error>> {
        let Some((conn, atoms, root)) = &self.conn else {
            return Ok(());
        };
        let activate = ClientMessageEvent::new(
            32,
            window,
            atoms._NET_ACTIVE_WINDOW,
            [SOURCE_APPLICATION, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        conn.send_event(
            false,
            *root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            activate,
        )?;
        conn.flush()?;
        Ok(())
    }

    /// Take focus for a rename, then hand it back to the window that had it.
    fn take_keys(&self, on: bool) {
        let asked = self.input_hint(on).and_then(|()| {
            if on {
                self.before
                    .set(self.active().filter(|&w| Some(w) != self.xid()));
                self.xid().map_or(Ok(()), |xid| self.activate(xid))
            } else {
                self.before.take().map_or(Ok(()), |w| self.activate(w))
            }
        });
        if let Err(e) = asked {
            myna_core::info_log!("captions", "cannot hand the keyboard over: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_reads_back_as_written_and_nothing_else_does() {
        let place = Place {
            x: 10,
            y: -4,
            width: 600,
            height: 140,
        };
        assert_eq!(Place::parse(&place.line()), Some(place));
        assert_eq!(Place::parse("1 2 3"), None);
        assert_eq!(Place::parse("1 2 0 4"), None);
        assert_eq!(Place::parse("a b c d"), None);
    }

    #[test]
    fn a_move_or_resize_never_leaves_the_screen_or_shrinks_past_a_line() {
        let place = Place {
            x: 100,
            y: 100,
            width: 400,
            height: 120,
        };
        let screen = (1280, 800);
        assert_eq!(
            place.moved_by(-50, 30, screen),
            Place {
                x: 50,
                y: 130,
                ..place
            }
        );
        assert_eq!(place.moved_by(-500, -500, screen).x, 0);
        assert_eq!(place.moved_by(5000, 0, screen).x, 1280 - 400);
        let small = place.sized(10, 10, screen);
        assert_eq!((small.width, small.height), MIN_SIZE);
        let big = place.sized(5000, 5000, screen);
        assert_eq!((big.x, big.y, big.width, big.height), (0, 0, 1280, 800));
    }

    #[test]
    fn the_first_place_is_bottom_centre_and_any_place_stays_on_screen() {
        let first = Place::default_on((1280, 800));
        assert_eq!(first.x + first.width / 2, 640);
        assert_eq!(first.y + first.height, 800 - DEFAULT_BOTTOM_GAP);
        let off = Place {
            x: 2000,
            y: -50,
            width: 3000,
            height: 100,
        };
        assert_eq!(
            off.within((1280, 800)),
            Place {
                x: 0,
                y: 0,
                width: 1280,
                height: 100
            }
        );
    }

    #[test]
    fn boxes_first_shown_together_stack_and_each_setup_keeps_its_own_file() {
        let first = Place::default_on((1280, 800));
        let second = first.stacked(1, (1280, 800));
        assert_eq!(second.x, first.x);
        assert_eq!(second.y, first.y - first.height - BOX_GAP);
        assert_eq!(first.stacked(0, (1280, 800)), first);
        let high = first.stacked(40, (1280, 800));
        assert_eq!(high.y, 0, "never off the top of the screen");
        assert_ne!(place_file("a"), place_file("b"));
        assert_eq!(place_file("a/../b"), place_file("a_.._b"));
        assert_ne!(place_file("a"), shared_place_file());
    }

    /// The window's own X11 properties, read over a connection of the test's.
    fn property(x11: &X11, name: u32, kind: impl Into<u32>) -> Vec<u32> {
        let (conn, ..) = x11.conn.as_ref().expect("an X11 display");
        conn.get_property(false, x11.xid().unwrap(), name, kind, 0, 32)
            .unwrap()
            .reply()
            .unwrap()
            .value32()
            .map(Iterator::collect)
            .unwrap_or_default()
    }

    /// On an X11 display, the window keeps above, refuses focus, moves and
    /// resizes itself and writes its place down; only a rename takes keys.
    #[test]
    fn on_x11_the_window_keeps_out_of_the_way_and_keeps_its_place() {
        crate::overlay::tests::on_gtk_thread(|| {
            if !Kind::X11.display_supports() {
                eprintln!("not an X11 display: the layer-shell host has none of this");
                return;
            }
            let file = std::env::temp_dir().join(format!("captions-place-{}", std::process::id()));
            drop(std::fs::remove_file(&file));

            let window = gtk::Window::new();
            let host = Host::install_keeping(Kind::X11, &window, file.clone(), None, 0);
            let Host::X11(x11) = &host else {
                panic!("an X11 host");
            };
            window.present();
            crate::overlay::tests::until("mapped", || window.is_mapped() && x11.xid().is_some());
            crate::overlay::tests::until("refused focus", || {
                property(x11, AtomEnum::WM_HINTS.into(), AtomEnum::WM_HINTS).get(1) == Some(&0)
            });
            let (_, atoms, _) = x11.conn.as_ref().unwrap();
            let protocols = property(x11, atoms.WM_PROTOCOLS, AtomEnum::ATOM);
            assert!(!protocols.contains(&atoms.WM_TAKE_FOCUS), "{protocols:?}");

            let first = host.place();
            host.mover()(-40, -30);
            host.resizer()(first.width + 50, first.height + 20);
            let now = host.place();
            assert_eq!(
                (now.x, now.y, now.width, now.height),
                (
                    first.x - 40,
                    first.y - 30,
                    first.width + 50,
                    first.height + 20
                )
            );
            crate::overlay::tests::until("the place is written down", || {
                saved_place(&file) == Some(now)
            });

            host.take_keys(true);
            assert_eq!(
                property(x11, AtomEnum::WM_HINTS.into(), AtomEnum::WM_HINTS).get(1),
                Some(&1)
            );
            host.take_keys(false);
            assert_eq!(
                property(x11, AtomEnum::WM_HINTS.into(), AtomEnum::WM_HINTS).get(1),
                Some(&0)
            );
            window.destroy();
            drop(std::fs::remove_file(&file));
        });
    }
}
