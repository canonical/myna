//! bubble - the held-text draft, drawn as a bubble above the pill.
//!
//! With a processing graph on, the daemon holds a dictation back from the
//! field and publishes it as `DraftText` and `DraftTail`. On GNOME the
//! `myna-shell` extension draws it (`draft.js`); where the HUD hosts itself
//! this does, in the same window as the pill, so the host's bottom-centre
//! placement puts it above the pill and centred on it, as `draftPlace.js`
//! does. The text is shown, never logged.

use std::cell::Cell;
use std::f64::consts::FRAC_PI_4;

use gtk::prelude::*;
use gtk4 as gtk;

/// Space between the bubble and the pill, where the tail points down.
pub const PILL_GAP: i32 = 14;
/// Side of the square, turned 45 degrees, that points at the pill.
pub const TAIL_SIZE: f64 = 16.0;
/// The widest the bubble grows before its text wraps.
pub const MAX_WIDTH: i32 = 640;
/// Kept clear on each side of a bubble on a screen narrower than that.
pub const SCREEN_MARGIN: i32 = 16;
/// How long the bubble takes to drain back into the pill (`style.css`).
pub const DRAIN_MS: u64 = 160;

/// The bubble's own class, for tests and `style.css`: the box that holds
/// the text, which scrolls once the text is taller than the screen allows.
pub const CLASS: &str = "myna-hud-draft";
/// The text's class: its padding and size.
const TEXT_CLASS: &str = "myna-hud-draft-text";
/// The bubble with its tail, which grows and drains as one.
const BUBBLE_CLASS: &str = "myna-hud-draft-bubble";
/// Drives the grow and drain: transitioned by `style.css`.
pub const HIDDEN_CLASS: &str = "myna-hud-draft-hidden";

/// The pill's grey (`.myna-hud-pill`, #2f2f2f); the tail is the bubble's.
const FILL: f64 = 47.0 / 255.0;
/// The corner radius of the tail's square.
const TAIL_RADIUS: f64 = 3.0;

#[derive(Debug)]
pub struct DraftBubble {
    root: gtk::Box,
    label: gtk::Label,
    scroller: gtk::ScrolledWindow,
    /// Bumped on every change, so a drain overtaken by new text keeps it.
    generation: Cell<u64>,
    shown: Cell<bool>,
}

impl Default for DraftBubble {
    fn default() -> Self {
        Self::new()
    }
}

impl DraftBubble {
    pub fn new() -> Self {
        let label = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .use_markup(true)
            .can_focus(false)
            .build();
        label.add_css_class(TEXT_CLASS);
        // The end of the dictation is what is being said: keep it in view.
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .can_focus(false)
            .child(&label)
            .build();
        scroller.add_css_class(CLASS);
        scroller.vadjustment().connect_changed(|adjustment| {
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });

        let tail = gtk::DrawingArea::builder()
            .content_height(PILL_GAP)
            .hexpand(true)
            .can_target(false)
            .build();
        tail.set_draw_func(draw_tail);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_halign(gtk::Align::Center);
        root.set_can_target(false);
        root.append(&scroller);
        root.append(&tail);
        root.add_css_class(BUBBLE_CLASS);
        root.add_css_class(HIDDEN_CLASS);
        root.set_visible(false);
        Self {
            root,
            label,
            scroller,
            generation: Cell::new(0),
            shown: Cell::new(false),
        }
    }

    /// The bubble and its tail, to stack above the pill.
    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// The text shown, as Pango markup.
    pub fn label(&self) -> &gtk::Label {
        &self.label
    }

    /// Keep the text within `screen` logical pixels of height, or leave it
    /// unbounded when that is unknown.
    pub fn fit_height(&self, screen: Option<i32>) {
        self.scroller.set_max_content_height(max_height(screen));
    }

    /// Whether the bubble is up, draining or not.
    pub fn is_shown(&self) -> bool {
        self.shown.get()
    }

    /// Show `markup`; it grows out of the pill when it was not up.
    pub fn show(&self, markup: &str) {
        self.generation.set(self.generation.get() + 1);
        self.label.set_markup(markup);
        self.shown.set(true);
        if self.root.is_visible() {
            // Up, or draining: back to full size at once, so a word arriving
            // just after the last does not flash.
            self.root.remove_css_class(HIDDEN_CLASS);
            return;
        }
        self.root.add_css_class(HIDDEN_CLASS);
        self.root.set_visible(true);
        let root = self.root.clone();
        gtk::glib::idle_add_local_once(move || root.remove_css_class(HIDDEN_CLASS));
    }

    /// Start draining back into the pill. Returns the generation that
    /// [`Self::finish_drain`] must be given, or `None` with nothing up.
    pub fn drain(&self) -> Option<u64> {
        if !self.shown.replace(false) {
            return None;
        }
        self.generation.set(self.generation.get() + 1);
        self.root.add_css_class(HIDDEN_CLASS);
        Some(self.generation.get())
    }

    /// Hide the drained bubble, unless text came back since `generation`.
    /// True when it went.
    pub fn finish_drain(&self, generation: u64) -> bool {
        if self.generation.get() != generation || self.shown.get() {
            return false;
        }
        self.root.set_visible(false);
        self.label.set_markup("");
        true
    }
}

/// The widest the bubble may be on a monitor `screen` logical pixels wide,
/// or on any when that is unknown.
pub fn max_width(screen: Option<i32>) -> i32 {
    screen.map_or(MAX_WIDTH, |width| {
        MAX_WIDTH.min(width - 2 * SCREEN_MARGIN).max(0)
    })
}

/// The tallest the bubble's text may be on a monitor `screen` logical
/// pixels tall, or on any when that is unknown (GTK's -1: no cap): half the
/// screen leaves the pill, the tail and a panel room below it.
pub fn max_height(screen: Option<i32>) -> i32 {
    screen.map_or(-1, |height| height / 2)
}

/// The corner of a rounded square turned 45 degrees, centred 1px inside the
/// bubble's bottom edge so the two meet without a seam, pointing at the pill.
fn draw_tail(_: &gtk::DrawingArea, cr: &gtk::cairo::Context, width: i32, _: i32) {
    let half = TAIL_SIZE / 2.0;
    cr.translate(f64::from(width) / 2.0, -1.0);
    cr.rotate(FRAC_PI_4);
    let (left, top, right, bottom) = (-half, -half, half, half);
    let r = TAIL_RADIUS;
    cr.new_sub_path();
    cr.arc(right - r, top + r, r, -FRAC_PI_4 * 2.0, 0.0);
    cr.arc(right - r, bottom - r, r, 0.0, FRAC_PI_4 * 2.0);
    cr.arc(left + r, bottom - r, r, FRAC_PI_4 * 2.0, FRAC_PI_4 * 4.0);
    cr.arc(left + r, top + r, r, FRAC_PI_4 * 4.0, FRAC_PI_4 * 6.0);
    cr.close_path();
    cr.set_source_rgb(FILL, FILL, FILL);
    if let Err(e) = cr.fill() {
        myna_core::dbg_log!("hud", "draft tail: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bubble_fits_a_narrow_screen() {
        assert_eq!(max_width(None), MAX_WIDTH);
        assert_eq!(max_width(Some(1920)), MAX_WIDTH);
        assert_eq!(max_width(Some(480)), 480 - 2 * SCREEN_MARGIN);
        assert_eq!(max_width(Some(0)), 0);
    }

    #[test]
    fn the_bubble_leaves_a_short_screen_room_for_the_pill() {
        assert_eq!(max_height(None), -1);
        assert_eq!(max_height(Some(300)), 150);
    }
}
