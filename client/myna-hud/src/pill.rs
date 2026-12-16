//! pill — the HUD pill widget (feature 004), extracted from the window so it
//! can live either in a borderless overlay toplevel ([`crate::window`]) or
//! embedded inside another window (the `--serve-dbus` publisher's preview).
//!
//! It owns the widget tree (mic icon, status label, GPU wave ribbon), the
//! live state, the GL renderer, the frame clock, and the accent/motion
//! subscriptions. Every *decision* is delegated to the pure modules
//! ([`crate::states`], [`crate::hud_logic`], [`crate::vumeter`],
//! [`crate::ribbon`], [`crate::notice_slot`]); this owns only widgets and
//! their wiring.
//!
//! The pill knows nothing about the surface: click-through, positioning and
//! window typing are overlay concerns that live in [`crate::window`].

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
use myna_platform::appearance::{Appearance, Freshness};
use myna_platform::{Profile, Subscription};

use crate::accent::palette_for;
use crate::appearance;
use crate::bar::BarView;
use crate::gl::RibbonRenderer;
use crate::hud_logic::{
    HudStyle, PILL_COLOR_CLASSES, icon_for_severity, indicator_visible_for_severity,
    pill_color_class, ribbon_phase_for_state_key,
};
use crate::notice_slot::NoticeSlot;
use crate::ribbon::{RibbonInput, RibbonPhase, compute_ribbon_model};
use crate::segmented_meter::SegmentedMeterView;
#[cfg(dev_lab)]
use crate::shader::hex_to_rgb;
use crate::states::Descriptor;
use crate::vumeter::levels_to_intensity;

/// The pill's resting width: a floor just above the natural content width
/// (icon + the bar's own 160px minimum) for a one-line status, so the pill
/// hugs its content the way GNOME's OSD does. A longer status grows the
/// pill up to [`LABEL_MAX_CHARS`], then wraps.
pub const PILL_WIDTH: i32 = 240;

/// The label's wrap width, in characters: a status up to this long stays on
/// one line and the pill grows to fit it; a longer one wraps at it.
///
/// GTK offers no pixel maximum for a widget, and the alternatives do not
/// work here (all measured): `AdwClamp` bounds the child's *allocation*, not
/// the window's natural size, so the window grew to 700px; a
/// `GtkScrolledWindow` hands its child unlimited width, so the label stops
/// wrapping altogether and the window reached 1280px. `max-width-chars` is
/// the lever that does bound a wrapping label.
pub const LABEL_MAX_CHARS: i32 = 30;

/// The ribbon's height, matching the extension's `RIBBON_HEIGHT`.
pub const RIBBON_HEIGHT: i32 = 32;

/// The pill's resting height with the default (`bar`) indicator: padding,
/// one label line, the gap, and the 6px bar. A floor, like [`PILL_WIDTH`].
pub const PILL_HEIGHT: i32 = 58;

/// The CSS class that brightens the pill under a high-contrast preference
/// (FR-022), defined in `style.css`.
pub const HIGH_CONTRAST_CLASS: &str = "myna-hud-high-contrast";

/// The most recent level push and when it arrived — the vumeter decays by
/// *arrival age*, so a stalled publisher visibly falls to the floor instead
/// of freezing mid-wave (R16a).
#[derive(Clone, Copy, Debug)]
struct LevelSample {
    rms: f64,
    peak: f64,
    at: Instant,
}

/// The mutable state the frame clock reads.
struct PillState {
    descriptor: Descriptor,
    notice: NoticeSlot,
    level: Option<LevelSample>,
    /// Forced by a state transition; `None` lets the ribbon manage itself.
    phase: RibbonPhase,
    phase_since: Instant,
    started: Instant,
    reduced_motion: bool,
    #[cfg(dev_lab)]
    /// Lab override: when `Some`, replaces the desktop-derived
    /// `reduced_motion` and is not clobbered by a live preference change.
    reduced_motion_override: Option<bool>,
    palette: crate::shader::RibbonPalette,
    /// The accent last read from the theme, so the palette is rebuilt only
    /// when the colour genuinely changes rather than every frame.
    accent: Option<crate::shader::Rgb>,
    /// The HUD's audio-level presentation: the GPU ribbon or the classic
    /// segmented meter. Pushed by the publisher over `HudStyle`, never read
    /// from settings here — see `myna_desktop::dbus::hud_style`.
    hud_style: HudStyle,
    #[cfg(dev_lab)]
    /// Lab override: when `Some`, replaces the published `hud_style` and is
    /// not clobbered by a publisher push, like `reduced_motion_override`.
    hud_style_override: Option<HudStyle>,
    #[cfg(dev_lab)]
    /// Lab override: when `Some`, forces the accent hex instead of the
    /// desktop's — libadwaita has no public runtime accent setter (it is a
    /// desktop preference), so the lab forces the palette directly.
    accent_override: Option<String>,
    #[cfg(dev_lab)]
    /// Lab override: when `Some`, forces high-contrast on/off instead of the
    /// desktop's `gtk-interface-contrast` / `Adw.StyleManager:high-contrast`.
    /// Like reduced-motion, this survives live preference changes while set.
    #[cfg(dev_lab)]
    high_contrast_override: Option<bool>,
}

/// The HUD pill: a `gtk::Box` styled `.myna-hud-pill`, self-driving.
#[expect(
    clippy::struct_field_names,
    reason = "root gtk::Box widget field is naturally named pill"
)]
pub struct Pill {
    pill: gtk::Box,
    icon: gtk::Image,
    label: gtk::Label,
    ribbon: gtk::GLArea,
    bar: Rc<BarView>,
    meter: Rc<SegmentedMeterView>,
    state: Rc<RefCell<PillState>>,
    renderer: Rc<RefCell<Option<RibbonRenderer>>>,
    /// Owns the accent/reduced-motion subscriptions; dropped with the pill,
    /// so no preference callback can outlive it.
    preferences: RefCell<Option<Subscription>>,
    appearance: Rc<dyn Appearance>,
    /// What the daemon says it is doing, and the timer that redraws its
    /// elapsed time while it is shown.
    activity: RefCell<Option<myna_core::activity::Activity>>,
    /// Whether the line may say how to end a step: only where Escape is held.
    escape_hint: std::cell::Cell<bool>,
    clock: RefCell<Option<glib::SourceId>>,
    /// The lab accent-override provider: sets the bar accent to the override
    /// hex so that CSS-driven view follows the lab selector too (the ribbon
    /// gets it via the palette). `None` when unset, or cleared.
    #[cfg(dev_lab)]
    accent_override_css: RefCell<Option<gtk::CssProvider>>,
}

impl std::fmt::Debug for Pill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pill").finish_non_exhaustive()
    }
}

impl Pill {
    /// Build the pill and wire its clock, renderer and preference tracking.
    pub fn new(profile: Profile) -> Rc<Self> {
        load_resources();

        let icon = gtk::Image::from_icon_name(icon_for_severity(None));
        icon.add_css_class("myna-hud-icon");
        icon.set_pixel_size(24);
        icon.set_valign(gtk::Align::Center);

        let label = gtk::Label::new(None);
        label.add_css_class("myna-hud-label");
        // Centred: with the mic on the left and nothing on the right, a
        // left-aligned line sits off-centre in the pill, and a wrapped
        // reason reads as ragged rather than as a balanced block.
        label.set_xalign(0.5);
        label.set_justify(gtk::Justification::Center);
        // Wrap rather than ellipsize: a critical error's reason is the one
        // piece of text the user actually needs to read, and "Microphone
        // unavailable — check…" helps nobody. The width is bounded by the
        // pill instead, so wrapping is what absorbs a long reason.
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_natural_wrap_mode(gtk::NaturalWrapMode::Word);
        label.set_max_width_chars(LABEL_MAX_CHARS);

        let ribbon = gtk::GLArea::new();
        ribbon.add_css_class("myna-hud-ribbon");
        ribbon.set_height_request(RIBBON_HEIGHT);
        ribbon.set_hexpand(true);

        let bar = BarView::new();
        let meter = SegmentedMeterView::new();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_hexpand(true);
        // A notice or error hides the indicator, leaving the label alone in a
        // box that would otherwise pack it against the top edge.
        content.set_valign(gtk::Align::Center);
        content.append(&label);
        content.append(bar.widget());
        content.append(meter.widget());
        content.append(&ribbon);

        let pill = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        pill.add_css_class("myna-hud-pill");
        // The pill's own request is its resting size; the toplevel (or the
        // embedding container) takes it from here.
        pill.set_size_request(PILL_WIDTH, -1);
        pill.append(&icon);
        pill.append(&content);

        let appearance = appearance::for_profile(profile, &ribbon);
        let initial = appearance.read();
        let state = Rc::new(RefCell::new(PillState {
            descriptor: crate::states::state_to_descriptor(None, ""),
            notice: NoticeSlot::default(),
            level: None,
            phase: RibbonPhase::Unfold,
            phase_since: Instant::now(),
            started: Instant::now(),
            reduced_motion: initial.reduced_motion,
            #[cfg(dev_lab)]
            reduced_motion_override: None,
            // No styled widget is rooted yet, so this is the fallback
            // palette; sync_palette() re-resolves from the theme once the
            // ribbon is mapped.
            palette: palette_for(initial.accent).as_ribbon_palette(),
            accent: None,
            // The default until the publisher says otherwise: nothing is
            // drawn before the first bus event anyway, so no wrong meter is
            // ever visible.
            hud_style: HudStyle::default(),
            #[cfg(dev_lab)]
            hud_style_override: None,
            #[cfg(dev_lab)]
            accent_override: None,
            #[cfg(dev_lab)]
            high_contrast_override: None,
        }));

        let this = Rc::new(Self {
            pill,
            icon,
            label,
            ribbon,
            bar,
            meter,
            state,
            renderer: Rc::default(),
            preferences: RefCell::new(None),
            appearance,
            activity: RefCell::new(None),
            escape_hint: std::cell::Cell::new(false),
            clock: RefCell::new(None),
            #[cfg(dev_lab)]
            accent_override_css: RefCell::new(None),
        });

        this.connect_palette();
        this.connect_renderer();
        this.connect_clock();
        this.connect_preferences();
        this.sync_high_contrast();
        this.sync_palette();
        this.push_reduced_motion();
        this.apply_descriptor(crate::states::state_to_descriptor(None, ""));
        this
    }

    /// The pill's root widget, to embed in a window or another container.
    pub fn widget(&self) -> &gtk::Box {
        &self.pill
    }

    /// The ribbon area, for the window to read its allocation (input region).
    pub fn ribbon(&self) -> &gtk::GLArea {
        &self.ribbon
    }

    /// The segmented meter, for the window to read its allocation when the
    /// `vumeter` hud-style is active (input region).
    pub fn meter(&self) -> &gtk::Widget {
        self.meter.widget()
    }

    /// The accent level bar, for the window to read its allocation when the
    /// `bar` hud-style is active (input region).
    pub fn bar(&self) -> &gtk::Widget {
        self.bar.widget()
    }

    /// Current descriptor (for lab sync when the HUD auto-dismisses locally).
    pub fn current_descriptor(&self) -> Descriptor {
        self.state.borrow().descriptor.clone()
    }

    /// Current wire state string (e.g. "idle", "notice", "error") for lab sync.
    pub fn current_wire_state(&self) -> String {
        let d = self.state.borrow().descriptor.clone();
        // Reverse of `states::state_to_descriptor` — only needed for lab sync
        // where the HUD may have returned to idle locally without a bus
        // publish (notifier-side timeout).
        match d.key {
            crate::states::DictationState::Idle => crate::states::wire::IDLE.to_string(),
            crate::states::DictationState::Loading => crate::states::wire::LOADING.to_string(),
            crate::states::DictationState::Recording => crate::states::wire::RECORDING.to_string(),
            crate::states::DictationState::Transcribing => {
                crate::states::wire::TRANSCRIBING.to_string()
            }
            crate::states::DictationState::Finalizing => {
                crate::states::wire::FINALIZING.to_string()
            }
            crate::states::DictationState::Notice => crate::states::wire::NOTICE.to_string(),
            crate::states::DictationState::Error => crate::states::wire::ERROR.to_string(),
            crate::states::DictationState::Active => "active".to_string(),
        }
    }

    // ── State in ────────────────────────────────────────────────────────

    /// Apply a state descriptor: label, icon, colour class, ribbon phase,
    /// held notice, and visibility. Positioning/input-region are the
    /// window's concern (its opacity is bound to the pill's visibility).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API takes owned Descriptor from state_to_descriptor"
    )]
    pub fn apply_descriptor(self: &Rc<Self>, descriptor: Descriptor) {
        let now = self.now_ms();
        // Server auto-dismisses `notice` after its own longer hold. Client
        // keeps showing for its own minimum (slower reading) and ignores
        // server `idle` until that minimum completes, unless a new
        // non-idle state arrives (which replaces immediately).
        if descriptor.hidden {
            let (is_showing, expires_at) = {
                let state = self.state.borrow();
                (state.notice.is_showing(now), state.notice.expires_at())
            };
            if is_showing {
                if let Some(expires_at) = expires_at {
                    // Still within client's minimum for a `notice` — keep
                    // showing and schedule the idle for the remaining time.
                    #[expect(
                        clippy::as_conversions,
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "non-negative remaining notice hold ms to u64 timer"
                    )]
                    let remaining = (expires_at - now).max(0.0) as u64;
                    let this_weak = Rc::downgrade(self);
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(remaining),
                        move || {
                            if let Some(this) = this_weak.upgrade() {
                                // Only go idle if still the same notice (no
                                // replacement in the meantime).
                                let still = {
                                    let s = this.state.borrow();
                                    s.notice.expires_at() == Some(expires_at)
                                        && s.notice.is_showing(this.now_ms())
                                };
                                if still {
                                    this.apply_descriptor(crate::states::state_to_descriptor(
                                        None, "",
                                    ));
                                    if let Some(root) = this.pill.root() {
                                        if let Some(window) = root.downcast_ref::<gtk::Window>() {
                                            if window.has_css_class("myna-hud-window") {
                                                // The same fade as the
                                                // window's own hide path.
                                                this.pill.add_css_class(
                                                    crate::window::FADE_HIDDEN_CLASS,
                                                );
                                                let window = window.clone();
                                                glib::timeout_add_local_once(
                                                    std::time::Duration::from_millis(
                                                        crate::window::FADE_MS,
                                                    ),
                                                    move || window.set_visible(false),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    );
                }
                return;
            }
        }
        {
            let mut state = self.state.borrow_mut();
            if descriptor.severity.is_some() {
                state
                    .notice
                    .hold(descriptor.severity, &descriptor.status_text, now);
            } else {
                state.notice.clear();
            }
            if let Some(phase) = ribbon_phase_for_state_key(descriptor.key) {
                // `flow` during the fresh-session unfold reveal is a no-op,
                // so the reveal is never cut short.
                let unfolding = state.phase == RibbonPhase::Unfold
                    && state.phase_since.elapsed().as_millis() < 400;
                if !(phase == RibbonPhase::Flow && unfolding) && state.phase != phase {
                    state.phase = phase;
                    state.phase_since = Instant::now();
                }
            }
            state.descriptor = descriptor.clone();
        }

        // Drive the views' state animations (loading pulse, finalize
        // settle) from the same descriptor.
        self.bar.set_state(descriptor.key, descriptor.severity);
        self.meter.set_state(descriptor.key, descriptor.severity);

        self.show_line(&descriptor);
        self.icon
            .set_icon_name(Some(icon_for_severity(descriptor.severity)));

        for class in PILL_COLOR_CLASSES {
            self.pill.remove_css_class(class);
        }
        if let Some(class) = pill_color_class(descriptor.key, descriptor.severity) {
            self.pill.add_css_class(class);
        }

        // The indicator is hidden for a notice or error OR when
        // the whole pill is hidden at idle — the latter matters because the
        // frame clock only queues a render while the indicator is visible, so
        // hiding it here is what makes idle cost no GPU. Which indicator is
        // shown follows the `hud-style` setting (ribbon/vumeter/bar).
        let visible = !descriptor.hidden && indicator_visible_for_severity(descriptor.severity);
        let style = {
            let state = self.state.borrow();
            state.hud_style
        };
        self.ribbon
            .set_visible(visible && style == HudStyle::Ribbon);
        self.meter
            .widget()
            .set_visible(visible && style == HudStyle::Vumeter);
        self.bar
            .widget()
            .set_visible(visible && style == HudStyle::Bar);

        // Nothing is shown at idle (FR-002/X3) — push-to-talk means the
        // resting state is an absent HUD, not an empty one. The pill keeps
        // its footprint (so the overlay window stays a stable size for the
        // host); it is the WINDOW's opacity that makes it vanish — see
        // `HudWindow::apply_descriptor` — and in the embedded lab preview
        // there is no window, so the pill is simply left empty at idle.
        // Either way the ribbon above is hidden, so nothing draws.

        // Announce the change to assistive technology: the status text is
        // the accessible description, and it is content-free by contract.
        // (`show_line` set it, with a long step's elapsed time.)
        // Live announcement (GTK 4.14+): `Label` alone is only spoken on
        // focus, but the HUD is deliberately non-focusable chrome
        // (`window.set_can_focus(false)`, DOCK, empty input region).  The
        // explicit announcement is the AT-SPI live-region signal Orca
        // speaks even without focus.  Only for `notice`/`error` (severity
        // present) — the continuous `Recording`/`Finalizing` states would
        // spam.
        if descriptor.severity.is_some() && !descriptor.status_text.is_empty() {
            self.announce(&descriptor.status_text);
        }
    }

    /// The label, and the accessible label with it: the daemon's own text,
    /// or what a long step is doing and for how long.
    fn show_line(&self, descriptor: &Descriptor) {
        let activity = self.activity.borrow();
        let line = crate::states::status_line(
            descriptor,
            activity.as_ref(),
            glib::real_time() / 1000,
            self.escape_hint.get(),
        );
        self.label.set_text(&line);
        self.pill
            .update_property(&[gtk::accessible::Property::Label(&line)]);
    }

    /// Say how to end a step, from the next line drawn.
    pub fn set_escape_hint(&self, hint: bool) {
        self.escape_hint.set(hint);
    }

    /// What the daemon is doing now, or nothing. A step past its threshold
    /// takes the label and counts its elapsed time once a second.
    pub fn set_activity(self: &Rc<Self>, activity: Option<myna_core::activity::Activity>) {
        *self.activity.borrow_mut() = activity;
        let descriptor = self.state.borrow().descriptor.clone();
        self.show_line(&descriptor);
        let running = self.activity.borrow().is_some();
        let mut clock = self.clock.borrow_mut();
        match (running, clock.is_some()) {
            (true, false) => {
                let this = Rc::downgrade(self);
                *clock = Some(glib::timeout_add_seconds_local(1, move || {
                    let Some(this) = this.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    let descriptor = this.state.borrow().descriptor.clone();
                    this.show_line(&descriptor);
                    glib::ControlFlow::Continue
                }));
            }
            (false, true) => {
                if let Some(id) = clock.take() {
                    id.remove();
                }
            }
            _ => {}
        }
    }

    /// Say `text` to a screen reader, politely: an announcement that waits
    /// for what is being said. Asked of the toplevel: the same call on the
    /// pill emitted no AT-SPI signal (GTK 4.24, X11).
    pub fn announce(&self, text: &str) {
        // GTK 4.2x segfaults announcing from a toplevel when there is no
        // accessibility bus to carry it, as in a bare test session; with no
        // bus there is no screen reader to hear it either.
        if !a11y_bus_available() {
            return;
        }
        let toplevel = self
            .pill
            .root()
            .and_then(|r| r.downcast::<gtk::Window>().ok());
        match toplevel {
            Some(window) => window.announce(text, gtk::AccessibleAnnouncementPriority::Medium),
            None => self
                .pill
                .announce(text, gtk::AccessibleAnnouncementPriority::Medium),
        }
    }

    /// A level push from the publisher. Never deduplicated — the arrival
    /// time is what keeps a steady voice from decaying (R16a).
    pub fn push_level(&self, rms: f64, peak: f64) {
        self.state.borrow_mut().level = Some(LevelSample {
            rms,
            peak,
            at: Instant::now(),
        });
        self.bar.push_level(rms, peak);
        self.meter.push_level(rms, peak);
    }

    fn now_ms(&self) -> f64 {
        self.state.borrow().started.elapsed().as_secs_f64() * 1000.0
    }

    // ── Wiring ──────────────────────────────────────────────────────────

    /// Resolve the accent once the ribbon is rooted, and again whenever the
    /// theme recomputes its style.
    fn connect_palette(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.ribbon.connect_map(move |_| {
            if let Some(this) = this.upgrade() {
                this.schedule_accent_resync();
            }
        });
    }

    fn connect_renderer(self: &Rc<Self>) {
        let renderer = Rc::clone(&self.renderer);
        self.ribbon.connect_realize(move |area| {
            area.make_current();
            if let Some(error) = area.error() {
                myna_core::info_log!("hud-gl", "GL context failed: {error}");
                return;
            }
            match RibbonRenderer::realize() {
                Ok(built) => *renderer.borrow_mut() = Some(built),
                Err(e) => myna_core::info_log!("hud-gl", "ribbon shader failed to build: {e}"),
            }
        });

        let renderer_unrealize = Rc::clone(&self.renderer);
        self.ribbon.connect_unrealize(move |area| {
            area.make_current();
            if let Some(mut built) = renderer_unrealize.borrow_mut().take() {
                built.unrealize();
            }
        });

        let renderer_render = Rc::clone(&self.renderer);
        let state = Rc::clone(&self.state);
        self.ribbon.connect_render(move |area, _ctx| {
            let borrowed = renderer_render.borrow();
            let Some(renderer) = borrowed.as_ref() else {
                return glib::Propagation::Proceed;
            };

            // The GLArea's framebuffer is in device pixels.
            let scale = area.scale_factor();
            let width = area.width() * scale;
            let height = area.height() * scale;
            if width <= 0 || height <= 0 {
                return glib::Propagation::Proceed;
            }

            let state = state.borrow();
            let model = build_model(&state);
            renderer.render(&model, &state.palette, width, height);
            glib::Propagation::Proceed
        });
    }

    /// Drive the animation from the frame clock rather than a timer, so the
    /// ribbon advances in step with the compositor and stops when not
    /// drawing. The tick is attached to the pill widget, so it works whether
    /// the pill is a toplevel's child or embedded.
    fn connect_clock(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.pill.add_tick_callback(move |_widget, _clock| {
            let Some(this) = this.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // The ribbon repaints through the GLArea; the vumeter and the
            // accent bar through their own snapshot. Queue whichever is
            // currently visible so a hidden indicator costs no GPU / redraw.
            if this.ribbon.is_visible() {
                this.ribbon.queue_render();
            }
            if this.meter.widget().is_visible() {
                this.meter.queue_draw();
            }
            if this.bar.widget().is_visible() {
                this.bar.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    }

    fn connect_preferences(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        let watch = self.appearance.watch(Box::new(move |freshness| {
            let Some(this) = this.upgrade() else { return };
            // Motion comes straight from its own sources, so it is always
            // read now — unless the lab has pinned it.
            #[cfg(dev_lab)]
            {
                let mut state = this.state.borrow_mut();
                if state.reduced_motion_override.is_none() {
                    state.reduced_motion = this.appearance.read().reduced_motion;
                }
            }
            #[cfg(not(dev_lab))]
            {
                this.state.borrow_mut().reduced_motion = this.appearance.read().reduced_motion;
            }
            // Recompute the non-ribbon views' pulse pace.
            this.push_reduced_motion();

            // High contrast is a plain setting too — unless the lab has
            // pinned it, re-read the desktop preference live.
            // (The override survives while set, like reduced-motion.)
            #[cfg(dev_lab)]
            let high_changed = {
                let state = this.state.borrow();
                state.high_contrast_override.is_none()
            };
            #[cfg(not(dev_lab))]
            let high_changed = true;
            if high_changed {
                this.sync_high_contrast_inner(None);
            }

            // The accent is a computed CSS colour, readable immediately only
            // on libadwaita's own notification (it reloads the accent
            // provider before notifying); anything else waits for the next
            // frame.
            match freshness {
                Freshness::Current => this.sync_palette(),
                Freshness::NextFrame => this.schedule_accent_resync(),
            }
        }));
        *self.preferences.borrow_mut() = Some(watch);
    }

    /// Apply/remove the high-contrast CSS class from `GtkSettings:gtk-interface-contrast`
    /// (FR-022). The class brightens the pill's border and background so it
    /// stays legible against any wallpaper; severity also carries an icon
    /// change (never colour-only — FR-007's icon/`microphone-disabled` for a
    /// critical error), so contrast mode never reduces legibility to colour
    /// alone.
    fn sync_high_contrast(&self) {
        self.sync_high_contrast_inner(None);
    }

    fn sync_high_contrast_inner(&self, forced: Option<bool>) {
        let high = if let Some(v) = forced {
            v
        } else {
            #[cfg(dev_lab)]
            {
                let state = self.state.borrow();
                if let Some(v) = state.high_contrast_override {
                    v
                } else {
                    self.appearance.read().high_contrast
                }
            }
            #[cfg(not(dev_lab))]
            {
                self.appearance.read().high_contrast
            }
        };
        if high {
            self.pill.add_css_class(HIGH_CONTRAST_CLASS);
        } else {
            self.pill.remove_css_class(HIGH_CONTRAST_CLASS);
        }
    }

    /// Force a re-read of the theme's accent at the next frame.
    pub fn resync_accent(self: &Rc<Self>) {
        self.schedule_accent_resync();
    }

    /// Forward the current reduce-animation preference to the non-ribbon
    /// views so they travel at the right pace (slower under reduced motion).
    fn push_reduced_motion(&self) {
        let reduced = {
            let state = self.state.borrow();
            state.reduced_motion
        };
        self.bar.set_reduced_motion(reduced);
        self.meter.set_reduced_motion(reduced);
    }

    /// Switch the audio-level presentation: the accent level bar, the GPU
    /// ribbon or the classic segmented meter.
    ///
    /// The value arrives from the publisher's `HudStyle` property; the HUD
    /// reads no settings store of its own.
    pub fn set_hud_style(self: &Rc<Self>, style: HudStyle) {
        {
            let mut state = self.state.borrow_mut();
            // A lab override outranks the publisher and survives its pushes,
            // exactly like the reduced-motion and high-contrast overrides.
            #[cfg(dev_lab)]
            if state.hud_style_override.is_some() {
                return;
            }
            if state.hud_style == style {
                return;
            }
            state.hud_style = style;
        }
        // Re-assert the visibility split so the newly shown indicator
        // reflects the current state immediately (not just at the next
        // descriptor).
        self.apply_descriptor(self.current_descriptor());
    }

    /// Override the indicator style for lab previewing. `None` releases the
    /// override; the next publisher push (or the current value until then)
    /// takes over again.
    #[cfg(dev_lab)]
    pub fn set_hud_style_override(self: &Rc<Self>, style: Option<HudStyle>) {
        {
            let mut state = self.state.borrow_mut();
            state.hud_style_override = style;
            match style {
                Some(style) if state.hud_style != style => state.hud_style = style,
                _ => return,
            }
        }
        self.apply_descriptor(self.current_descriptor());
    }

    #[cfg(dev_lab)]
    /// Override the reduced-motion mode (the lab's accessibility toggle).
    /// `None` returns to the desktop preference.
    pub fn set_reduced_motion_override(&self, value: Option<bool>) {
        let mut state = self.state.borrow_mut();
        state.reduced_motion_override = value;
        if let Some(v) = value {
            state.reduced_motion = v;
        } else {
            state.reduced_motion = self.appearance.read().reduced_motion;
        }
        drop(state);
        self.push_reduced_motion();
        self.ribbon.queue_render();
    }

    /// Force the accent to a `#rrggbb` hex (the lab's override). `None`
    /// returns to the desktop accent. libadwaita has no public runtime
    /// accent setter (it is a desktop preference), so the lab forces the
    /// ribbon palette directly, and the CSS-driven bar follows through an
    /// injected high-priority CSS rule.
    #[cfg(dev_lab)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public dev_lab API takes owned Option<String> override"
    )]
    pub fn set_accent_override(&self, hex: Option<String>) {
        self.state.borrow_mut().accent_override.clone_from(&hex);
        self.sync_accent_override_css(hex.as_deref());
        self.sync_palette();
    }

    /// Install/clear the lab accent-override CSS so the CSS-driven bar
    /// follows the lab selector too. The override is a high-priority rule on
    /// its accent colour; `None` removes it.
    #[cfg(dev_lab)]
    fn sync_accent_override_css(&self, hex: Option<&str>) {
        let Some(display) = gdk::Display::default() else {
            *self.accent_override_css.borrow_mut() = None;
            return;
        };
        let provider = gtk::CssProvider::new();
        match hex {
            Some(hex) => {
                let css = format!(".myna-hud-bar {{ color: {hex}; }}");
                provider.load_from_string(&css);
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_USER,
                );
                *self.accent_override_css.borrow_mut() = Some(provider);
            }
            None => {
                // Drop the old provider (removes its rules from the display).
                *self.accent_override_css.borrow_mut() = None;
            }
        }
        // Force the bar to re-resolve its CSS colour.
        self.bar.queue_draw();
    }

    /// Force high-contrast on/off for the lab; `None` returns to the desktop
    /// preference (`GtkSettings` `gtk-interface-contrast` with libadwaita
    /// `high-contrast` fallback). Works on any libadwaita 1.x — the
    /// `high-contrast` property existed before `gtk-interface-contrast`.
    #[cfg(dev_lab)]
    pub fn set_high_contrast_override(&self, value: Option<bool>) {
        self.state.borrow_mut().high_contrast_override = value;
        self.sync_high_contrast_inner(value);
    }

    fn schedule_accent_resync(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.ribbon.add_tick_callback(move |_area, _clock| {
            if let Some(this) = this.upgrade() {
                this.sync_palette();
            }
            glib::ControlFlow::Break
        });
    }

    /// Read the desktop's accent and rebuild the palette if it changed.
    fn sync_palette(&self) {
        let mut state = self.state.borrow_mut();
        // A lab override wins over the desktop entirely.
        #[cfg(dev_lab)]
        let palette = match state.accent_override.as_deref() {
            Some(hex) => crate::accent::resolve_theme_accent_palette(hex_to_rgb(hex)),
            None => palette_for(self.appearance.read().accent),
        };
        #[cfg(not(dev_lab))]
        let palette = palette_for(self.appearance.read().accent);
        let accent = palette.main_rgb();
        if state.accent == Some(accent) {
            return;
        }
        state.accent = Some(accent);
        state.palette = palette.as_ribbon_palette();
        drop(state);
        self.ribbon.queue_render();
    }
}

/// Build the current frame's ribbon model from the live state.
fn build_model(state: &PillState) -> crate::ribbon::RibbonModel {
    let elapsed_ms = state.started.elapsed().as_secs_f64() * 1000.0;
    let envelope = match state.level {
        Some(sample) => {
            let age_ms = sample.at.elapsed().as_secs_f64() * 1000.0;
            levels_to_intensity(sample.rms, sample.peak, age_ms)
        }
        None => 0.0,
    };

    compute_ribbon_model(RibbonInput {
        envelope,
        elapsed_ms,
        phase: state.phase,
        phase_elapsed_ms: state.phase_since.elapsed().as_secs_f64() * 1000.0,
        #[cfg(dev_lab)]
        reduced_motion: state
            .reduced_motion_override
            .unwrap_or(state.reduced_motion),
        #[cfg(not(dev_lab))]
        reduced_motion: state.reduced_motion,
        severity_tint: state.notice.severity(),
        ..Default::default()
    })
}

/// Install the pill's stylesheet and icons on the display. The icons join
/// hicolor, so the desktop's theme still wins wherever the HUD can see it.
fn load_resources() {
    static ICONS: std::sync::Once = std::sync::Once::new();
    ICONS.call_once(|| {
        #[expect(
            clippy::expect_used,
            reason = "embedded myna-hud.gresource is compiled into the binary by build.rs"
        )]
        gtk::gio::resources_register_include!("myna-hud.gresource")
            .expect("the HUD's icon resources");
    });
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        gtk::IconTheme::for_display(&display).add_resource_path("/com/canonical/Myna/Hud/icons");
    }
}

/// Whether the session bus has, or can start, the accessibility bus: what
/// GTK asks for first. Read once.
fn a11y_bus_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return false;
        };
        let asks = |method: &str, args: Option<glib::Variant>| {
            bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                args.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
            .ok()
        };
        let owned = asks("NameHasOwner", Some(("org.a11y.Bus",).to_variant()))
            .and_then(|r| r.child_value(0).get::<bool>())
            .unwrap_or(false);
        owned
            || asks("ListActivatableNames", None)
                .and_then(|r| r.child_value(0).get::<Vec<String>>())
                .is_some_and(|names| names.iter().any(|n| n == "org.a11y.Bus"))
    })
}
