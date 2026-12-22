//! The caption overlay: an undecorated, translucent window that shows the
//! tail of a transcript, laid out by Pango and bottom-anchored like a
//! subtitle. Dragging the pill moves it; the corner grip resizes it, and its
//! height decides how many lines show. Everything but the pill lets clicks
//! through to what is underneath until the pointer comes near.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::AnimationExt;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use myna_settings::captions_look::{DEFAULT_FONT, Labels, Look, Rgb, WINDOW_OPACITY, WINDOW_TINT};

/// A shadow behind the words: colour, offset and blur.
pub(crate) type Shadow = (gdk::RGBA, f32, f32, f32);

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub font: pango::FontDescription,
    pub text: gdk::RGBA,
    pub tentative: gdk::RGBA,
    pub background: gdk::RGBA,
    pub shadows: Vec<Shadow>,
    pub lines: i32,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font: pango::FontDescription::from_string(DEFAULT_FONT),
            text: gdk::RGBA::new(1.0, 1.0, 1.0, 1.0),
            tentative: gdk::RGBA::new(0.80, 0.84, 0.88, 0.85),
            background: gdk::RGBA::new(0.0, 0.0, 0.0, 0.55),
            shadows: vec![(gdk::RGBA::new(0.0, 0.0, 0.0, 0.8), 0.0, 1.5, 3.0)],
            lines: 2,
        }
    }
}

fn rgba(color: Rgb, alpha: f32) -> gdk::RGBA {
    let channel = |v: u8| f32::from(v) / 255.0;
    gdk::RGBA::new(channel(color.0), channel(color.1), channel(color.2), alpha)
}

/// A chosen font description: what it leaves out is the face's regular
/// weight and style, and the overlay's own family and size.
fn chosen_font(font: &str) -> pango::FontDescription {
    let mut chosen = pango::FontDescription::from_string(font);
    let own = pango::FontDescription::from_string(DEFAULT_FONT);
    let set = chosen.set_fields();
    if !set.contains(pango::FontMask::FAMILY) {
        chosen.set_family(own.family().as_deref().unwrap_or("Sans"));
    }
    if !set.contains(pango::FontMask::SIZE) {
        chosen.set_size(own.size());
    }
    if !set.contains(pango::FontMask::WEIGHT) {
        chosen.set_weight(pango::Weight::Normal);
    }
    if !set.contains(pango::FontMask::STYLE) {
        chosen.set_style(pango::Style::Normal);
    }
    chosen
}

impl Style {
    /// The overlay as the user set it; unset parts are the overlay's own.
    pub fn of(look: &Look) -> Self {
        let mut style = Self::default();
        if let Some(font) = &look.font {
            style.font = chosen_font(font);
        }
        if look.tint.is_some() || look.opacity.is_some() {
            let alpha = f32::from(look.opacity.unwrap_or(WINDOW_OPACITY)) / 100.0;
            style.background = rgba(look.tint.unwrap_or(WINDOW_TINT), alpha);
        }
        if let Some(palette) = look.palette(WINDOW_TINT) {
            style.text = rgba(palette.ink, 1.0);
            style.tentative = rgba(palette.tentative, 1.0);
            let shadow = palette.shadow;
            style.shadows = vec![
                (rgba(shadow, 1.0), 0.0, 0.0, 4.0),
                (rgba(shadow, 1.0), 1.0, 1.0, 1.0),
            ];
        }
        style
    }
}

/// A page of older words, and what asks for the one before it.
pub(crate) type Answer = Box<dyn FnOnce(Option<(String, u64)>)>;
/// Asks for the older words that end at a count.
pub(crate) type Ask = Rc<dyn Fn(u64, Answer)>;

/// The captions as someone who scrolled up reads them: they stand still, and
/// older words are fetched as the reader gets near them.
pub(crate) struct Past {
    /// Pixels the words stand lower than the newest would.
    offset: f32,
    text: String,
    stable: usize,
    /// The words and height of each page, the newest first.
    pages: Vec<(String, f32)>,
    before: u64,
    asking: bool,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "Pango pixel height to graphene f32"
)]
fn height_of(layout: &pango::Layout) -> f32 {
    layout.pixel_size().1 as f32
}

/// Captions fade out once nothing new has been said for this long.
const FADE_AFTER: Duration = Duration::from_secs(6);

/// The chrome stays this long after the pointer leaves the overlay...
const LINGER: Duration = Duration::from_secs(1);
/// ...or this long after a press on the handle, time to reach the close
/// button or the grip.
const HOLD: Duration = Duration::from_secs(5);

/// Height of the clear strip above the caption box that holds the handle.
const HANDLE_STRIP: i32 = 40;

const PAD_H: f32 = 24.0;
const PAD_V: f32 = 14.0;
const RADIUS: f32 = 14.0;

#[cfg_attr(
    not(test),
    expect(
        clippy::wildcard_imports,
        reason = "gtk-rs subclass imp module shares parent imports"
    )
)]
mod imp {
    use super::*;

    pub struct Caption {
        /// Scrolled up: the words as they were then, and the older ones.
        pub(crate) past: RefCell<Option<Past>>,
        /// What asks for the newest of the older words; 0 when there are none.
        pub newest_past: Cell<u64>,
        pub(crate) ask: RefCell<Option<Ask>>,
        pub on_scrolled: RefCell<Option<Listener>>,
        pub text: RefCell<String>,
        pub stable: Cell<usize>,
        pub style: RefCell<Style>,
        pub changed: Cell<Instant>,
        pub fade: RefCell<Option<adw::TimedAnimation>>,
        /// Fade the words after a quiet spell; off, they stay.
        pub fades: Cell<bool>,
        /// The pointer is near, or a control has the keyboard: the words
        /// stay while it is so, for the user is about to use a control.
        pub near: Cell<bool>,
        pub focused: Cell<bool>,
    }

    impl std::fmt::Debug for Caption {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Caption").finish_non_exhaustive()
        }
    }

    impl Default for Caption {
        fn default() -> Self {
            Self {
                past: RefCell::default(),
                newest_past: Cell::default(),
                ask: RefCell::default(),
                on_scrolled: RefCell::default(),
                text: RefCell::default(),
                stable: Cell::default(),
                style: RefCell::default(),
                changed: Cell::new(Instant::now()),
                fade: RefCell::default(),
                fades: Cell::new(true),
                near: Cell::default(),
                focused: Cell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Caption {
        const NAME: &'static str = "MynaCaption";
        type Type = super::Caption;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Label);
        }
    }

    impl ObjectImpl for Caption {
        fn constructed(&self) {
            self.parent_constructed();
            let widget = self.obj();
            glib::timeout_add_local(
                Duration::from_millis(250),
                glib::clone!(
                    #[weak]
                    widget,
                    #[upgrade_or]
                    glib::ControlFlow::Break,
                    move || {
                        widget.fade_if_quiet();
                        glib::ControlFlow::Continue
                    }
                ),
            );
        }
    }

    impl WidgetImpl for Caption {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (240, 960, -1, -1);
            }
            let line = self.obj().line_height();
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                reason = "GTK widget measure converts pixel floats to i32"
            )]
            let (minimum, natural) = (
                (line + 2.0 * PAD_V).ceil() as i32,
                (line * self.style.borrow().lines as f32 + 2.0 * PAD_V).ceil() as i32,
            );
            (minimum, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            // The pages are as high as they were at another width.
            self.obj().to_latest();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            #[expect(
                clippy::as_conversions,
                clippy::cast_precision_loss,
                reason = "GTK widget pixel dimensions to graphene f32"
            )]
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let style = self.style.borrow();
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, RADIUS));
            snapshot.append_color(&style.background, &bounds);

            let text = self.text.borrow();
            let past = self.past.borrow();
            let (shown, stable) = match &*past {
                Some(past) => (past.text.as_str(), past.stable),
                None if text.is_empty() => ("Listening…", 0),
                None => (text.as_str(), self.stable.get()),
            };
            let layout = widget.lay_out(shown);
            if stable < shown.len() {
                let attrs = pango::AttrList::new();
                let c = &style.tentative;
                let scale = |v: f32| {
                    #[expect(
                        clippy::as_conversions,
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "normalized 0.0..=1.0 colour channel to Pango u16"
                    )]
                    let scaled = (v * 65535.0) as u16;
                    scaled
                };
                let mut color = pango::AttrColor::new_foreground(
                    scale(c.red()),
                    scale(c.green()),
                    scale(c.blue()),
                );
                color.set_start_index(u32::try_from(stable).unwrap_or(u32::MAX));
                color.set_end_index(u32::try_from(shown.len()).unwrap_or(u32::MAX));
                attrs.insert(color);
                layout.set_attributes(Some(&attrs));
            }

            // Whole lines only, bottom-anchored: the newest words sit on the
            // last line and older ones scroll up out of the clip.
            let visible = widget.room();
            let text_height = height_of(&layout);
            let top = h - PAD_V - visible;
            snapshot.push_clip(&graphene::Rect::new(0.0, top, w, visible));
            let shadows: Vec<gsk::Shadow> = style
                .shadows
                .iter()
                .map(|(color, dx, dy, radius)| gsk::Shadow::new(*color, *dx, *dy, *radius))
                .collect();
            let draw = |layout: &pango::Layout, y: f32| {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(PAD_H, y));
                snapshot.push_shadow(&shadows);
                snapshot.append_layout(layout, &style.text);
                snapshot.pop();
                snapshot.restore();
            };
            let offset = past.as_ref().map_or(0.0, |past| past.offset);
            let mut y = top + visible - text_height + offset;
            draw(&layout, y);
            for (page, height) in past.iter().flat_map(|past| &past.pages) {
                y -= height;
                if y < top + visible && y + height > top {
                    draw(&widget.lay_out(page), y);
                }
            }
            snapshot.pop();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Caption(ObjectSubclass<imp::Caption>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Caption {
    pub fn new(style: Style) -> Self {
        let caption: Self = glib::Object::new();
        caption.imp().style.replace(style);
        caption
    }

    pub fn set_text(&self, text: String, stable: usize) {
        let imp = self.imp();
        if *imp.text.borrow() == text && imp.stable.get() == stable {
            return;
        }
        self.update_property(&[gtk::accessible::Property::Label(&text)]);
        imp.text.replace(text);
        imp.stable.set(stable);
        self.wake();
        self.queue_draw();
    }

    /// Fade the caption away after a quiet spell, as a subtitle disappears
    /// when nobody is talking. New words bring it straight back.
    fn fade_if_quiet(&self) {
        let imp = self.imp();
        if !imp.fades.get()
            || self.scrolled()
            || self.opacity() < 1.0
            || imp.fade.borrow().is_some()
            || self.held()
            || imp.changed.get().elapsed() < FADE_AFTER
        {
            return;
        }
        let target = adw::PropertyAnimationTarget::new(self, "opacity");
        let fade = adw::TimedAnimation::new(self, 1.0, 0.0, 800, target);
        fade.connect_done(glib::clone!(
            #[weak(rename_to = caption)]
            self,
            move |_| {
                caption.imp().fade.take();
            }
        ));
        fade.play();
        imp.fade.replace(Some(fade));
    }

    /// Whether the pointer is near or a control has focus: the box then
    /// neither fades nor goes.
    pub fn held(&self) -> bool {
        let imp = self.imp();
        imp.near.get() || imp.focused.get()
    }

    pub(crate) fn hold(&self, near: Option<bool>, focused: Option<bool>) {
        let imp = self.imp();
        imp.near.set(near.unwrap_or(imp.near.get()));
        imp.focused.set(focused.unwrap_or(imp.focused.get()));
        if self.held() {
            self.wake();
        }
    }

    /// Restyle, and show the result: a caption faded for quiet would
    /// otherwise take the change invisibly, which reads as ignored.
    pub fn set_style(&self, style: Style) {
        self.to_latest();
        self.imp().style.replace(style);
        self.wake();
        self.queue_resize();
        self.queue_draw();
    }

    /// Bring a faded caption back for another quiet spell: also when its
    /// window returns with the words it faded on.
    pub(crate) fn wake(&self) {
        let imp = self.imp();
        imp.changed.set(Instant::now());
        if let Some(fade) = imp.fade.take() {
            fade.reset();
        }
        self.set_opacity(1.0);
    }

    /// `text` as the caption lays it out.
    fn lay_out(&self, text: &str) -> pango::Layout {
        let layout = self.create_pango_layout(Some(text));
        layout.set_font_description(Some(&self.imp().style.borrow().font));
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "pixel width scaled by pango::SCALE into Pango units"
        )]
        let width = ((self.width() as f32 - 2.0 * PAD_H).max(1.0) * pango::SCALE as f32) as i32;
        layout.set_width(width);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(pango::Alignment::Center);
        layout
    }

    /// The height of the whole lines that fit.
    fn room(&self) -> f32 {
        let line = self.line_height();
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "GTK widget pixel height to graphene f32"
        )]
        let height = self.height() as f32;
        ((height - 2.0 * PAD_V) / line).floor().max(1.0) * line
    }

    /// Where older words come from.
    pub(crate) fn ask_with(&self, ask: Ask) {
        self.imp().ask.replace(Some(ask));
    }

    /// What asks for the words before those shown now.
    pub(crate) fn set_past(&self, newest: u64) {
        self.imp().newest_past.set(newest);
    }

    pub(crate) fn connect_scrolled(&self, f: impl Fn(bool) + 'static) {
        self.imp().on_scrolled.replace(Some(Box::new(f)));
    }

    pub(crate) fn scrolled(&self) -> bool {
        self.imp().past.borrow().is_some()
    }

    fn tell_scrolled(&self, on: bool) {
        if let Some(f) = &*self.imp().on_scrolled.borrow() {
            f(on);
        }
    }

    /// Show the newest words again.
    pub(crate) fn to_latest(&self) {
        if self.imp().past.take().is_some() {
            self.wake();
            self.queue_draw();
            self.tell_scrolled(false);
        }
    }

    /// Scroll by `lines`, up when positive.
    pub(crate) fn scroll(&self, lines: f32) {
        self.scroll_by(lines * self.line_height());
    }

    fn scroll_by(&self, by: f32) {
        let imp = self.imp();
        let room = self.room();
        if !self.scrolled() {
            let text = imp.text.borrow().clone();
            let more = imp.newest_past.get() > 0 || height_of(&self.lay_out(&text)) > room;
            if by <= 0.0 || text.is_empty() || !more {
                return;
            }
            imp.past.replace(Some(Past {
                offset: 0.0,
                text,
                stable: imp.stable.get(),
                pages: Vec::new(),
                before: imp.newest_past.get(),
                asking: false,
            }));
            self.wake();
            self.tell_scrolled(true);
        }
        let (mut ask, mut ended) = (None, false);
        if let Some(past) = &mut *imp.past.borrow_mut() {
            let words = height_of(&self.lay_out(&past.text));
            let content = words + past.pages.iter().map(|(_, height)| height).sum::<f32>();
            past.offset = (past.offset + by).clamp(0.0, (content - room).max(0.0));
            ended = by < 0.0 && past.offset <= 0.0;
            // A box's height ahead, so the next turn of the wheel finds words.
            if past.before > 0 && !past.asking && content - room - past.offset < room {
                past.asking = true;
                ask = Some(past.before);
            }
        }
        if ended {
            self.to_latest();
            return;
        }
        self.queue_draw();
        let source = imp.ask.borrow().clone();
        if let (Some(before), Some(source)) = (ask, source) {
            source(
                before,
                Box::new(glib::clone!(
                    #[weak(rename_to = caption)]
                    self,
                    move |page| caption.older(before, page)
                )),
            );
        }
    }

    /// The page asked for with `asked` came, or there is none.
    fn older(&self, asked: u64, page: Option<(String, u64)>) {
        if let Some(past) = &mut *self.imp().past.borrow_mut() {
            if !past.asking || past.before != asked {
                return;
            }
            past.asking = false;
            past.before = page.as_ref().map_or(0, |(_, before)| *before);
            if let Some((text, _)) = page.filter(|(text, _)| !text.is_empty()) {
                let height = height_of(&self.lay_out(&text));
                past.pages.push((text, height));
            }
        }
        if self.scrolled() {
            self.scroll_by(0.0);
        }
    }

    pub fn lines(&self) -> i32 {
        self.imp().style.borrow().lines
    }

    fn line_height(&self) -> f32 {
        let layout = self.create_pango_layout(Some("Ág"));
        layout.set_font_description(Some(&self.imp().style.borrow().font));
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "Pango pixel height to graphene f32"
        )]
        let height = layout.pixel_size().1 as f32;
        height
    }
}

const CSS: &str = "
window.myna-captions { background: none; }
window.myna-captions .chrome { opacity: 0; transition: opacity 200ms; }
window.myna-captions.revealed .chrome { opacity: 1; }
window.myna-captions .handle { padding: 2px 8px; border-radius: 6px; font-size: smaller; }
window.myna-captions .handle > *:not(.turn-off) { opacity: .75; transition: opacity 200ms; }
window.myna-captions.revealed .handle > * { opacity: 1; }
window.myna-captions .turn-off { min-height: 30px; padding: 0 16px; border-radius: 15px;
  font-size: 13pt; font-weight: bold; background: #f4f4f4; color: #111; background-image: none;
  border: 1px solid alpha(black, .6); box-shadow: none; }
window.myna-captions .turn-off:hover { background: white; }
window.myna-captions .grip { min-width: 18px; min-height: 18px; margin: 4px;
  border-right: 3px solid alpha(white, .7); border-bottom: 3px solid alpha(white, .7);
  border-bottom-right-radius: 8px; }
";

thread_local! {
    static LOOK_CSS: gtk::CssProvider = gtk::CssProvider::new();
}

pub(crate) fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    let Some(display) = gdk::Display::default() else {
        return;
    };
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    LOOK_CSS.with(|look| {
        gtk::style_context_add_provider_for_display(
            &display,
            look,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    });
}

/// The pill, the close button and the grip in the tint the user chose; none
/// of it while they chose no tint.
fn chrome_css(look: &Look) -> String {
    let (Some(tint), Some(palette)) = (look.tint, look.palette(WINDOW_TINT)) else {
        return String::new();
    };
    let (r, g, b) = (tint.0, tint.1, tint.2);
    let ink = palette.ink.hex();
    format!(
        "window.myna-captions .handle, window.myna-captions .chrome.circular {{ \
           background-color: rgba({r}, {g}, {b}, .92); color: {ink}; }}\n\
         window.myna-captions .grip {{ border-color: alpha({ink}, .7); }}"
    )
}

/// Draw `caption` and its chrome in `look`.
pub(crate) fn follow(caption: &Caption, look: &Look) {
    LOOK_CSS.with(|css| css.load_from_string(&chrome_css(look)));
    caption.imp().fades.set(look.fades());
    caption.set_style(Style::of(look));
}

/// The way back to the newest words, there while the caption is scrolled up.
fn latest_button(caption: &Caption) -> gtk::Button {
    let latest = gtk::Button::builder()
        .icon_name("go-bottom-symbolic")
        .css_classes(["osd", "handle"])
        .tooltip_text("Latest captions")
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_end(10)
        .visible(false)
        .build();
    latest.connect_clicked(glib::clone!(
        #[weak]
        caption,
        move |_| caption.to_latest()
    ));
    caption.connect_scrolled(glib::clone!(
        #[weak]
        latest,
        move |on| latest.set_visible(on)
    ));
    latest
}

/// The wheel over the overlay scrolls the words.
fn wheel(caption: &Caption) -> gtk::EventControllerScroll {
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.connect_scroll(glib::clone!(
        #[weak]
        caption,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |wheel, _, down| {
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "GTK scroll distance f64 to graphene f32"
            )]
            let up = -down as f32;
            match wheel.unit() {
                gdk::ScrollUnit::Surface => caption.scroll_by(up),
                gdk::ScrollUnit::Wheel | _ => caption.scroll(up),
            }
            glib::Propagation::Stop
        }
    ));
    wheel
}

/// Six dots to take hold of, drawn in the text colour: not every icon theme
/// has a drag handle (Breeze names its own otherwise).
fn grip_dots() -> gtk::DrawingArea {
    let dots = gtk::DrawingArea::builder()
        .content_width(6)
        .content_height(10)
        .valign(gtk::Align::Center)
        .build();
    dots.set_draw_func(|area, cr, _, _| {
        let ink = area.color();
        cr.set_source_rgba(
            f64::from(ink.red()),
            f64::from(ink.green()),
            f64::from(ink.blue()),
            f64::from(ink.alpha()),
        );
        for (x, y) in [(1, 1), (5, 1), (1, 5), (5, 5), (1, 9), (5, 9)] {
            cr.arc(f64::from(x), f64::from(y), 1.0, 0.0, std::f64::consts::TAU);
            cr.close_path();
        }
        if let Err(e) = cr.fill() {
            myna_core::info_log!("captions", "cannot draw the grip: {e}");
        }
    });
    dots
}

/// What closes `window`, in its top right corner below the handle strip.
fn close_button(window: &gtk::Window) -> gtk::Button {
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .css_classes(["osd", "circular", "chrome"])
        .name("hide")
        .tooltip_text(Labels::default().hide_tip)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(HANDLE_STRIP + 6)
        .margin_end(6)
        .build();
    close.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| window.close()
    ));
    close
}

/// The labelled button that switches the captions off for good, in the pill
/// where it is always drawn and always takes clicks: the box may show one
/// word and go before anyone can hunt for a control.
fn turn_off_button(caption: &Caption) -> gtk::Button {
    let labels = Labels::default();
    let button = gtk::Button::builder()
        .label(labels.turn_off)
        .tooltip_text(labels.turn_off_tip)
        .name("turn-off")
        .css_classes(["turn-off"])
        .build();
    button.connect_has_focus_notify(glib::clone!(
        #[weak]
        caption,
        move |button| caption.hold(None, Some(button.has_focus()))
    ));
    button
}

/// The Turn Off button in the pill `pill`.
pub(crate) fn turn_off_in(pill: &gtk::Box) -> Option<gtk::Widget> {
    all_below(pill.upcast_ref()).find(|w| w.widget_name() == "turn-off")
}

/// The control named `name` in `window`.
fn control(window: &gtk::Window, name: &str) -> Option<gtk::Widget> {
    window
        .child()
        .and_then(|root| all_below(&root).find(|w| w.widget_name() == name))
}

/// Show or hide the buttons that act on the captions: while the box says
/// they are off there is nothing left for them to do.
pub(crate) fn set_controls(window: &gtk::Window, on: bool) {
    for name in ["turn-off", "hide"] {
        if let Some(button) = control(window, name) {
            button.set_visible(on);
        }
    }
}

/// Say the controls' words in `labels`.
pub(crate) fn set_labels(window: &gtk::Window, labels: &Labels) {
    if let Some(button) = control(window, "turn-off").and_downcast::<gtk::Button>() {
        button.set_label(&labels.turn_off);
        button.set_tooltip_text(Some(&labels.turn_off_tip));
    }
    if let Some(hide) = control(window, "hide") {
        hide.set_tooltip_text(Some(&labels.hide_tip));
    }
}

/// Call `f` when Turn Off is pressed.
pub(crate) fn on_turn_off(window: &gtk::Window, f: impl Fn() + 'static) {
    if let Some(button) = control(window, "turn-off").and_downcast::<gtk::Button>() {
        button.connect_clicked(move |_| f());
    }
}

/// The overlay window around `caption`, and its handle: a pill naming the
/// source, the one part that always takes the pointer, so the rest can let
/// clicks through.
pub(crate) fn window(
    app: &adw::Application,
    title: &str,
    caption: &Caption,
) -> (gtk::Window, gtk::Widget, Rc<Reveal>) {
    let source = gtk::Box::builder()
        .spacing(6)
        .css_classes(["osd", "handle"])
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(10)
        .tooltip_text("Drag to move")
        .build();
    source.append(&grip_dots());
    source.append(
        &gtk::Label::builder()
            .label(title)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(24)
            .build(),
    );
    source.append(&turn_off_button(caption));
    let window = gtk::Window::builder()
        .application(app)
        .title(format!("Captions – {title}"))
        .decorated(false)
        .resizable(true)
        .css_classes(["myna-captions"])
        .build();

    let close = close_button(&window);

    let latest = latest_button(caption);
    window.add_controller(wheel(caption));

    let grip = gtk::Box::builder()
        .css_classes(["grip", "chrome"])
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .build();
    if let Some(cursor) = gdk::Cursor::from_name("se-resize", None) {
        grip.set_cursor(Some(&cursor));
    }
    let press = gtk::GestureClick::new();
    press.connect_pressed(glib::clone!(
        #[weak]
        window,
        #[weak]
        grip,
        move |gesture, _, x, y| {
            let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() else {
                return;
            };
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "GTK gesture f64 coordinates to graphene f32"
            )]
            let origin = graphene::Point::new(x as f32, y as f32);
            let Some(point) = grip.compute_point(&window, &origin) else {
                return;
            };
            if let Some(device) = gesture.device() {
                toplevel.begin_resize(
                    gdk::SurfaceEdge::SouthEast,
                    Some(&device),
                    i32::try_from(gesture.current_button()).unwrap_or(0),
                    f64::from(point.x()),
                    f64::from(point.y()),
                    gesture.current_event_time(),
                );
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        }
    ));
    grip.add_controller(press);

    // The handle sits in a clear strip above the caption box, never on the
    // text; the strip passes clicks through like the rest.
    caption.set_margin_top(HANDLE_STRIP);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(caption));
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&source));
    handle.set_halign(gtk::Align::Start);
    handle.set_valign(gtk::Align::Start);
    overlay.add_overlay(&handle);
    overlay.add_overlay(&close);
    overlay.add_overlay(&latest);
    overlay.add_overlay(&grip);
    window.set_child(Some(&overlay));

    let escape = gtk::ShortcutController::new();
    escape.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Escape"),
        Some(gtk::NamedAction::new("window.close")),
    ));
    window.add_controller(escape);
    let reveal = Reveal::install(&window, source.upcast_ref());
    reveal.connect(glib::clone!(
        #[weak]
        caption,
        move |near| caption.hold(Some(near), None)
    ));
    pass_clicks_through(&window, source.upcast_ref(), &reveal);
    // Its controllers hold it weakly: the window keeps it, until it goes.
    let kept = Rc::clone(&reveal);
    window.connect_destroy(move |_| kept.cancel());
    (window, source.upcast(), reveal)
}

/// Let `window` move and resize itself, where nothing else can: a drag on
/// `pill` moves it `by` the pointer's travel, one on the corner grip sizes
/// it `to_size`. Both take the press before the window manager's handlers.
pub(crate) fn moves_itself(
    window: &gtk::Window,
    pill: &gtk::Widget,
    by: Rc<dyn Fn(i32, i32)>,
    to_size: Rc<dyn Fn(i32, i32)>,
) {
    let drag = gtk::GestureDrag::new();
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    // Until the pointer has gone a little way it is a click, for the
    // speaker buttons. Then the window moves under the pointer, so each
    // offset is what is left of the travel since the last move.
    let moving = Rc::new(Cell::new(false));
    drag.connect_drag_begin(glib::clone!(
        #[strong]
        moving,
        move |_, _, _| moving.set(false)
    ));
    drag.connect_drag_update(move |gesture, x, y| {
        let step = drag_step(&moving, pixels(x), pixels(y));
        if step.claim {
            gesture.set_state(gtk::EventSequenceState::Claimed);
        }
        if let Some((dx, dy)) = step.by {
            by(dx, dy);
        }
    });
    pill.add_controller(drag);

    let Some(grip) = all_below(window.upcast_ref()).find(|w| w.has_css_class("grip")) else {
        return;
    };
    // The window grows from its top left corner, which stays put: the
    // pointer in the window's own coordinates is where the corner goes.
    let resize = gtk::GestureDrag::new();
    resize.set_propagation_phase(gtk::PropagationPhase::Capture);
    let start = Rc::new(Cell::new((0, 0, 0, 0)));
    let in_window = glib::clone!(
        #[weak]
        window,
        #[weak]
        grip,
        #[upgrade_or]
        None,
        move |x: f64, y: f64| {
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "GTK gesture f64 coordinates to graphene f32"
            )]
            let point = graphene::Point::new(x as f32, y as f32);
            let at = grip.compute_point(&window, &point)?;
            Some((pixels(f64::from(at.x())), pixels(f64::from(at.y()))))
        }
    );
    let begin_at = in_window.clone();
    resize.connect_drag_begin(glib::clone!(
        #[weak]
        window,
        #[strong]
        start,
        move |gesture, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let (px, py) = begin_at(x, y).unwrap_or_default();
            start.set((window.width(), window.height(), px, py));
        }
    ));
    resize.connect_drag_update(move |gesture, x, y| {
        let Some((sx, sy)) = gesture.start_point() else {
            return;
        };
        let Some((px, py)) = in_window(sx + x, sy + y) else {
            return;
        };
        let (width, height, x0, y0) = start.get();
        to_size(width + px - x0, height + py - y0);
    });
    grip.add_controller(resize);
}

/// How far the pointer goes on the pill before a press is a drag.
const CLICK_SLOP: i32 = 4;

/// What a drag on the pill does with the pointer `dx`, `dy` from where the
/// window was last moved to.
#[derive(Debug, PartialEq, Eq)]
struct DragStep {
    /// The press is a drag from now on: the buttons under it get no click.
    claim: bool,
    by: Option<(i32, i32)>,
}

fn drag_step(moving: &Cell<bool>, dx: i32, dy: i32) -> DragStep {
    if !moving.get() && dx.abs() + dy.abs() < CLICK_SLOP {
        return DragStep {
            claim: false,
            by: None,
        };
    }
    DragStep {
        claim: !moving.replace(true),
        by: (dx != 0 || dy != 0).then_some((dx, dy)),
    }
}

/// A pointer offset in whole pixels.
fn pixels(offset: f64) -> i32 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "a pointer offset on a screen fits an i32"
    )]
    let whole = offset.round() as i32;
    whole
}

/// Every widget under `root`.
fn all_below(root: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> {
    let mut stack = vec![root.clone()];
    std::iter::from_fn(move || {
        let widget = stack.pop()?;
        let mut child = widget.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
        Some(widget)
    })
}

/// Clicks go to whatever is under the captions, except on the pill, until the
/// overlay is revealed (the pointer is near): then the whole of it takes
/// input, so it can be moved, resized or closed.
fn pass_clicks_through(window: &gtk::Window, pill: &gtk::Widget, reveal: &Rc<Reveal>) {
    let taken = Rc::new(Cell::new(None));
    // A window manager may drop the region when it maps the window again.
    window.connect_map(glib::clone!(
        #[strong]
        taken,
        move |_| taken.set(None)
    ));
    let apply = Rc::new(glib::clone!(
        #[weak]
        window,
        #[weak]
        pill,
        move |interactive: bool| {
            let Some(surface) = window.surface() else {
                return;
            };
            let area = if interactive {
                Some((0, 0, window.width().max(1), window.height().max(1)))
            } else {
                pill_area(&window, &pill)
            };
            let Some((x, y, width, height)) = area.filter(|_| taken.get() != area) else {
                return;
            };
            taken.set(area);
            surface.set_input_region(&gdk::cairo::Region::create_rectangle(
                &gdk::cairo::RectangleInt::new(x, y, width, height),
            ));
        }
    ));
    // From the first frame, or the window takes clicks meant for what is
    // under it until the timer below comes round.
    let first = Rc::clone(&apply);
    window.add_tick_callback(glib::clone!(
        #[weak]
        pill,
        #[weak]
        reveal,
        #[upgrade_or]
        glib::ControlFlow::Break,
        move |window, _| {
            first(reveal.shown.get());
            if pill_area(window, &pill).is_some() {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        }
    ));
    // The pill grows with its title and the speakers beside it.
    let follow = Rc::clone(&apply);
    glib::timeout_add_local(
        Duration::from_millis(250),
        glib::clone!(
            #[weak]
            window,
            #[weak]
            reveal,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                if window.is_mapped() {
                    follow(reveal.shown.get());
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    reveal.connect(move |shown| apply(shown));
}

/// Where the pill is in the window, once it has been laid out.
fn pill_area(window: &gtk::Window, pill: &gtk::Widget) -> Option<(i32, i32, i32, i32)> {
    let bounds = pill
        .compute_bounds(window)
        .filter(|_| pill.width() > 0 && pill.height() > 0)?;
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "graphene widget bounds to Cairo integer pixel rectangle"
    )]
    let area = (
        bounds.x().floor() as i32,
        bounds.y().floor() as i32,
        bounds.width().ceil() as i32,
        bounds.height().ceil() as i32,
    );
    Some(area)
}

type Listener = Box<dyn Fn(bool)>;

/// Whether the overlay shows its chrome (close button, grip) and takes
/// input. It follows the pointer, but lingers after it leaves and holds
/// after a press on the handle: crossing events around a click are not to
/// be trusted, and the controls must outlast the trip to them.
pub(crate) struct Reveal {
    window: glib::WeakRef<gtk::Window>,
    shown: Cell<bool>,
    inside: Cell<bool>,
    hold_until: Cell<Instant>,
    timer: RefCell<Option<glib::SourceId>>,
    listeners: RefCell<Vec<Listener>>,
}

impl Reveal {
    fn install(window: &gtk::Window, handle: &gtk::Widget) -> Rc<Self> {
        let reveal = Rc::new(Self {
            window: window.downgrade(),
            shown: Cell::new(false),
            inside: Cell::new(false),
            hold_until: Cell::new(Instant::now()),
            timer: RefCell::default(),
            listeners: RefCell::default(),
        });
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(glib::clone!(
            #[weak]
            reveal,
            move |_, _, _| reveal.pointer(true)
        ));
        motion.connect_motion(glib::clone!(
            #[weak]
            reveal,
            move |_, _, _| reveal.pointer(true)
        ));
        motion.connect_leave(glib::clone!(
            #[weak]
            reveal,
            move |_| reveal.pointer(false)
        ));
        window.add_controller(motion);
        // Capture phase: the drag gesture claims the press.
        let press = gtk::EventControllerLegacy::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        press.connect_event(glib::clone!(
            #[weak]
            reveal,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, event| {
                if matches!(
                    event.event_type(),
                    gdk::EventType::ButtonPress | gdk::EventType::ButtonRelease
                ) {
                    reveal.hold();
                }
                glib::Propagation::Proceed
            }
        ));
        handle.add_controller(press);
        reveal
    }

    /// Calls `f` with every change, and now with the current state.
    pub(crate) fn connect(&self, f: impl Fn(bool) + 'static) {
        f(self.shown.get());
        self.listeners.borrow_mut().push(Box::new(f));
    }

    fn pointer(self: &Rc<Self>, inside: bool) {
        if inside {
            self.inside.set(true);
            self.cancel();
            self.set(true);
        } else if self.inside.replace(false) {
            self.conceal_later();
        }
    }

    fn hold(self: &Rc<Self>) {
        self.hold_until.set(Instant::now() + HOLD);
        self.set(true);
        self.conceal_later();
    }

    fn conceal_later(self: &Rc<Self>) {
        self.cancel();
        let wait = self
            .hold_until
            .get()
            .saturating_duration_since(Instant::now())
            .max(LINGER);
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(wait, move || {
            let Some(reveal) = weak.upgrade() else { return };
            reveal.timer.take();
            if !reveal.inside.get() {
                reveal.set(false);
            }
        });
        self.timer.replace(Some(id));
    }

    fn cancel(&self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }

    fn set(&self, shown: bool) {
        if shown == self.shown.get() {
            return;
        }
        self.shown.set(shown);
        if let Some(window) = self.window.upgrade() {
            if shown {
                window.add_css_class("revealed");
            } else {
                window.remove_css_class("revealed");
            }
        }
        for f in self.listeners.borrow().iter() {
            f(shown);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gtk::gio;

    /// As Settings' and the HUD's: one thread for GTK, and only where
    /// `ui-check` and `cov` promise a display.
    pub(crate) fn on_gtk_thread(test: impl FnOnce() + Send + std::panic::UnwindSafe + 'static) {
        if std::env::var_os("MYNA_HUD_GTK_TESTS").is_none() {
            eprintln!("skipped: set MYNA_HUD_GTK_TESTS=1 under Xvfb");
            return;
        }
        gtk::test_synced(|| {
            adw::init().expect("libadwaita starts");
            test();
        });
    }

    /// Run the main loop until `done`.
    pub(crate) fn until(what: &str, done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "never happened: {what}");
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// The application the test windows belong to, one for the process as its
    /// name on the bus is.
    pub(crate) fn application() -> adw::Application {
        thread_local! {
            static APP: adw::Application = {
                let app = adw::Application::builder()
                    .application_id("com.canonical.Myna.CaptionsTest")
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                app
            };
        }
        APP.with(Clone::clone)
    }

    pub(crate) fn all(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        let mut child = root.first_child();
        while let Some(widget) = child {
            out.push(widget.clone());
            out.extend(all(&widget));
            child = widget.next_sibling();
        }
        out
    }

    impl Caption {
        /// What can be read here, the oldest first.
        pub(crate) fn reads(&self) -> Vec<String> {
            match &*self.imp().past.borrow() {
                Some(past) => past
                    .pages
                    .iter()
                    .rev()
                    .map(|(page, _)| page.clone())
                    .chain([past.text.clone()])
                    .collect(),
                None => vec![self.imp().text.borrow().clone()],
            }
        }
    }

    type Asked = Rc<RefCell<Vec<(u64, Answer)>>>;

    /// The overlay on screen, with three lines of room.
    struct Rig {
        caption: Caption,
        window: gtk::Window,
        pill: gtk::Widget,
        reveal: Rc<Reveal>,
        asked: Asked,
    }

    impl Rig {
        fn new() -> Self {
            install_css();
            // That of a line out of view would reach into view.
            let no_shadow = (gdk::RGBA::TRANSPARENT, 0.0, 0.0, 0.0);
            let style = Style {
                shadows: vec![no_shadow],
                ..Style::default()
            };
            let caption = Caption::new(style);
            let (window, pill, reveal) = window(&application(), "Talk", &caption);
            let box_height = 3.5 * caption.line_height() + 2.0 * PAD_V;
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "a pixel height"
            )]
            window.set_default_size(500, box_height as i32 + HANDLE_STRIP);
            let asked = Asked::default();
            caption.ask_with(Rc::new({
                let asked = Rc::clone(&asked);
                move |before, answer| asked.borrow_mut().push((before, answer))
            }));
            window.present();
            until("the overlay is laid out", || caption.height() > 0);
            assert_eq!(caption.room(), 3.0 * caption.line_height());
            Self {
                caption,
                window,
                pill,
                reveal,
                asked,
            }
        }

        fn says(&self, text: &str) {
            self.caption.set_text(text.to_owned(), text.len());
        }

        /// The pixels of the caption as it draws itself now.
        fn frame(&self) -> Vec<u8> {
            let snapshot = gtk::Snapshot::new();
            WidgetImpl::snapshot(self.caption.imp(), &snapshot);
            let renderer = gsk::CairoRenderer::new();
            renderer.realize(None::<&gdk::Surface>).unwrap();
            let texture = renderer.render_texture(snapshot.to_node().unwrap(), None);
            renderer.unrealize();
            let stride = usize::try_from(texture.width()).unwrap() * 4;
            let mut pixels = vec![0; stride * usize::try_from(texture.height()).unwrap()];
            texture.download(&mut pixels, stride);
            pixels
        }

        /// The pixels of a caption that ends with `text`, unscrolled.
        fn frame_of(&self, text: &str) -> Vec<u8> {
            assert!(!self.caption.scrolled());
            self.says(text);
            self.frame()
        }

        /// `frame` without the blank rows around its words: three lines are up
        /// to a pixel lower than thrice one, so the first ones stand a pixel
        /// higher when scrolled to than when they are all there is.
        fn words(&self, frame: &[u8]) -> Vec<Vec<u8>> {
            let stride = usize::try_from(self.caption.width()).unwrap() * 4;
            // Clear of the box's round corners.
            let rows: Vec<Vec<u8>> = frame
                .chunks(stride)
                .map(|row| row[stride / 4..stride / 4 * 3].to_vec())
                .collect();
            let inked = |row: &Vec<u8>| row.chunks(4).any(|pixel| pixel != &row[..4]);
            let first = rows.iter().position(inked).expect("words");
            let last = rows.iter().rposition(inked).expect("words");
            rows[first..=last].to_vec()
        }

        /// Turn the wheel over the window, down when positive.
        fn wheel(&self, down: f64) {
            let controllers = self.window.observe_controllers();
            let wheel = (0..controllers.n_items())
                .filter_map(|i| controllers.item(i))
                .find_map(|c| c.downcast::<gtk::EventControllerScroll>().ok())
                .expect("the window takes the wheel");
            assert!(wheel.emit_by_name::<bool>("scroll", &[&0.0_f64, &down]));
        }

        fn latest(&self) -> gtk::Button {
            all(self.window.upcast_ref())
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Button>().ok())
                .find(|b| b.tooltip_text().as_deref() == Some("Latest captions"))
                .expect("the way back")
        }

        fn answer(&self, page: Option<(&str, u64)>) {
            let (_, answer) = self.asked.borrow_mut().remove(0);
            answer(page.map(|(text, before)| (text.to_owned(), before)));
        }

        fn asked_before(&self) -> Vec<u64> {
            self.asked
                .borrow()
                .iter()
                .map(|(before, _)| *before)
                .collect()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.window.destroy();
        }
    }

    #[test]
    fn the_wheel_shows_the_lines_above_and_new_words_do_not_move_them() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            let top = rig.words(&rig.frame_of("a\nb\nc"));
            let middle = rig.words(&rig.frame_of("a\nb\nc\nd"));
            let newest = rig.words(&rig.frame_of("a\nb\nc\nd\ne"));
            assert!(middle != newest, "the frames tell lines apart");

            rig.wheel(-1.0);
            assert!(rig.caption.scrolled());
            let read = rig.frame();
            assert!(rig.words(&read) == middle, "one line up");
            rig.says("a\nb\nc\nd\ne\nf");
            assert!(rig.frame() == read, "it stands still for its reader");
            rig.wheel(-9.0);
            assert!(
                rig.words(&rig.frame()) == top,
                "and stops at the first line"
            );

            rig.wheel(1.0);
            assert!(rig.words(&rig.frame()) == middle, "one line back down");
            rig.wheel(9.0);
            assert!(!rig.caption.scrolled(), "the end follows the words again");
            let now = rig.frame();
            let newest = rig.frame_of("a\nb\nc\nd\ne\nf");
            assert!(now == newest, "with what was said meanwhile");
        });
    }

    #[test]
    fn older_pages_are_asked_for_once_each_and_read_above_the_words() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            let wanted = rig.words(&rig.frame_of("a\nb\nc"));
            rig.says("g\nh");
            rig.caption.set_past(7);

            rig.wheel(-1.0);
            rig.wheel(-1.0);
            assert_eq!(rig.asked_before(), [7], "asked once while it waits");
            rig.answer(Some(("d\ne\nf", 3)));
            assert_eq!(rig.caption.reads(), ["d\ne\nf", "g\nh"]);
            assert_eq!(rig.asked_before(), [3], "the next is fetched ahead");
            rig.answer(Some(("a\nb\nc", 0)));
            rig.wheel(-99.0);
            assert_eq!(rig.caption.reads(), ["a\nb\nc", "d\ne\nf", "g\nh"]);
            assert!(
                rig.words(&rig.frame()) == wanted,
                "the oldest lines are on top"
            );
            assert!(rig.asked_before().is_empty(), "there is nothing before 0");
        });
    }

    #[test]
    fn a_page_that_comes_late_or_not_at_all_changes_nothing() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            rig.says("a\nb\nc\nd");
            rig.caption.set_past(7);
            rig.wheel(-1.0);
            rig.caption.to_latest();
            rig.answer(Some(("late", 3)));
            assert!(!rig.caption.scrolled());

            // Asked twice, and the first answer is not taken for the second.
            rig.wheel(-1.0);
            rig.caption.to_latest();
            rig.caption.set_past(9);
            rig.wheel(-1.0);
            assert_eq!(rig.asked_before(), [7, 9]);
            rig.answer(Some(("late", 3)));
            assert_eq!(rig.caption.reads(), ["a\nb\nc\nd"]);
            rig.answer(None);
            assert_eq!(rig.caption.reads(), ["a\nb\nc\nd"]);
            rig.wheel(-1.0);
            assert!(rig.asked_before().is_empty(), "none is the end");
        });
    }

    #[test]
    fn what_has_nothing_above_does_not_scroll() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            rig.wheel(-1.0);
            assert!(!rig.caption.scrolled(), "no words yet");
            rig.says("a\nb");
            rig.wheel(-1.0);
            assert!(!rig.caption.scrolled(), "all of it is in view");
            rig.says("a\nb\nc\nd");
            rig.wheel(1.0);
            assert!(!rig.caption.scrolled(), "already at the newest");
        });
    }

    #[test]
    fn the_way_back_is_there_while_scrolled_and_a_new_look_takes_it_too() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            rig.says("a\nb\nc\nd\ne");
            let latest = rig.latest();
            assert!(!latest.is_visible());
            rig.wheel(-1.0);
            assert!(latest.is_visible());
            latest.emit_clicked();
            assert!(!rig.caption.scrolled());
            assert!(!latest.is_visible());

            rig.wheel(-1.0);
            rig.caption.set_style(Style::default());
            assert!(!rig.caption.scrolled(), "its pages have other heights now");
        });
    }

    #[test]
    fn captions_being_read_do_not_fade_away() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            rig.caption.hold(Some(false), Some(false));
            rig.says("a\nb\nc\nd");
            let quiet = || {
                let long_ago = Instant::now().checked_sub(FADE_AFTER * 2).unwrap();
                rig.caption.imp().changed.set(long_ago);
                rig.caption.fade_if_quiet();
                rig.caption.imp().fade.borrow().is_some()
            };
            rig.wheel(-1.0);
            assert!(!quiet());
            rig.caption.to_latest();
            assert!(quiet(), "the newest words do");
        });
    }

    #[test]
    fn captions_with_the_pointer_near_or_a_control_focused_do_not_fade() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            rig.caption.hold(Some(false), Some(false));
            rig.says("Um.");
            let quiet = || {
                let long_ago = Instant::now().checked_sub(FADE_AFTER * 2).unwrap();
                rig.caption.imp().changed.set(long_ago);
                rig.caption.fade_if_quiet();
                let fading = rig.caption.imp().fade.borrow().is_some();
                rig.caption.imp().fade.take();
                rig.caption.set_opacity(1.0);
                fading
            };
            rig.caption.hold(Some(true), None);
            assert!(!quiet(), "the pointer is near");
            rig.caption.hold(Some(false), Some(true));
            assert!(!quiet(), "a control has focus");
            rig.caption.hold(None, Some(false));
            assert!(quiet(), "otherwise it does");
        });
    }

    #[test]
    fn the_pointer_finds_the_title_above_the_words_and_then_the_controls() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            let (x, y, width, height) = pill_area(&rig.window, &rig.pill).expect("laid out");
            assert!(
                x >= 0 && y >= 0 && width > 16 && height > 4,
                "{width}x{height}"
            );
            let words = rig.caption.compute_bounds(&rig.window).unwrap();
            assert!(
                f64::from(y + height) <= f64::from(words.y()),
                "it takes no click meant for what is under the words"
            );

            rig.pill
                .downcast_ref::<gtk::Box>()
                .unwrap()
                .append(&gtk::Label::new(Some("Speaker 1")));
            until("the area grows with the title", || {
                pill_area(&rig.window, &rig.pill).is_some_and(|area| area.2 > width)
            });

            rig.reveal.pointer(true);
            assert!(rig.window.has_css_class("revealed"));
            rig.reveal.pointer(false);
            assert!(rig.window.has_css_class("revealed"), "time to reach them");
            until("they go once the pointer has", || {
                !rig.window.has_css_class("revealed")
            });
        });
    }

    #[test]
    fn the_handle_asks_no_icon_theme_for_its_grip() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            assert!(all(&rig.pill).iter().all(|w| !w.is::<gtk::Image>()));
        });
    }

    #[test]
    fn a_press_on_the_pill_is_a_click_until_the_pointer_goes_a_little_way() {
        let moving = Cell::new(false);
        let step = |dx, dy| drag_step(&moving, dx, dy);
        assert_eq!(
            step(1, 2),
            DragStep {
                claim: false,
                by: None
            }
        );
        assert_eq!(
            step(3, 2),
            DragStep {
                claim: true,
                by: Some((3, 2))
            }
        );
        assert_eq!(
            step(0, 0),
            DragStep {
                claim: false,
                by: None
            }
        );
        assert_eq!(
            step(-1, 0),
            DragStep {
                claim: false,
                by: Some((-1, 0))
            }
        );
    }

    #[test]
    fn a_window_that_moves_itself_takes_the_drags_on_its_pill_and_grip() {
        on_gtk_thread(|| {
            let rig = Rig::new();
            let count = |w: &gtk::Widget| w.observe_controllers().n_items();
            let grip = all(rig.window.upcast_ref())
                .into_iter()
                .find(|w| w.has_css_class("grip"))
                .unwrap();
            let (pill, corner) = (count(&rig.pill), count(&grip));
            moves_itself(
                &rig.window,
                &rig.pill,
                Rc::new(|_, _| {}),
                Rc::new(|_, _| {}),
            );
            assert_eq!(count(&rig.pill), pill + 1);
            assert_eq!(count(&grip), corner + 1);
        });
    }

    #[test]
    fn the_window_keeps_its_controls_coming_when_the_caller_lets_go() {
        on_gtk_thread(|| {
            install_css();
            let caption = Caption::new(Style::default());
            let (window, _, held) = window(&application(), "Talk", &caption);
            let reveal = Rc::downgrade(&held);
            drop(held);
            window.present();
            let reveal = reveal.upgrade().expect("the window holds it");
            reveal.pointer(true);
            assert!(window.has_css_class("revealed"));
            window.destroy();
        });
    }

    fn look(font: Option<&str>, opacity: Option<u8>, tint: Option<&str>) -> Look {
        Look {
            font: font.map(Into::into),
            opacity,
            tint: tint.and_then(Rgb::parse),
            fade: None,
        }
    }

    #[test]
    fn a_look_with_nothing_set_is_the_look_the_window_always_had() {
        assert_eq!(Style::of(&Look::default()), Style::default());
        assert_eq!(chrome_css(&Look::default()), "");
    }

    #[test]
    fn the_whole_font_description_counts() {
        let font = |text| Style::of(&look(Some(text), None, None)).font;
        let serif = font("Serif Bold Italic 30");
        assert_eq!(serif.family().as_deref(), Some("Serif"));
        assert_eq!(serif.weight(), pango::Weight::Bold);
        assert_eq!(serif.style(), pango::Style::Italic);
        assert_eq!(serif.size(), 30 * pango::SCALE);
    }

    #[test]
    fn a_font_leaves_out_its_regular_face_not_the_overlays_medium() {
        let regular = Style::of(&look(Some("Ubuntu Sans 12"), None, None)).font;
        assert_eq!(regular.weight(), pango::Weight::Normal);
        assert_eq!(regular.style(), pango::Style::Normal);
        let no_size = Style::of(&look(Some("Serif Italic"), None, None)).font;
        assert_eq!(no_size.size(), 26 * pango::SCALE);
        assert_eq!(no_size.style(), pango::Style::Italic);
    }

    #[test]
    fn the_tint_and_opacity_colour_the_box_and_the_words_stay_opaque() {
        let style = Style::of(&look(None, Some(30), Some("#fff3b0")));
        let bg = style.background;
        assert_eq!(
            (bg.red(), bg.green(), bg.blue(), bg.alpha()),
            (1.0, 243.0 / 255.0, 176.0 / 255.0, 0.3)
        );
        assert_eq!(style.text.alpha(), 1.0);
        assert!(style.text.red() < 0.2, "dark words on a light tint");
        assert_eq!(style.tentative.alpha(), 1.0);
        assert_ne!(style.tentative, style.text);
        assert!(style.shadows.iter().all(|(c, ..)| c.red() > 0.9));
    }

    #[test]
    fn a_tint_alone_keeps_the_windows_own_opacity_and_opacity_alone_its_black() {
        assert_eq!(
            Style::of(&look(None, None, Some("#102030")))
                .background
                .alpha(),
            0.55
        );
        let faded = Style::of(&look(None, Some(80), None));
        assert_eq!(faded.background.red(), 0.0);
        assert_eq!(faded.background.alpha(), 0.8);
        assert_eq!(faded.text, Style::default().text);
    }

    #[test]
    fn the_pill_and_buttons_take_the_tint_and_the_words_colour() {
        let css = chrome_css(&look(None, None, Some("#fff3b0")));
        assert!(css.contains("rgba(255, 243, 176, .92)"), "{css}");
        assert!(css.contains("color: #141414"), "{css}");
        assert_eq!(chrome_css(&look(None, Some(30), None)), "");
    }
}
