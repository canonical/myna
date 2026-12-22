//! What the page says while a model switch waits: after a few seconds a
//! note and Cancel, and later that a password or fingerprint prompt may be
//! waiting (#68: a prompt nobody answers holds the switch for minutes).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

/// The wait before the note appears, and before it says why.
pub(crate) const NOTE_AFTER: Duration = Duration::from_secs(3);
pub(crate) const PROMPT_AFTER: Duration = Duration::from_secs(30);

pub(crate) struct SwitchWait {
    group: adw::PreferencesGroup,
    prompt: gtk::Label,
    since: Cell<Option<Instant>>,
    ticker: RefCell<Option<glib::SourceId>>,
}

impl SwitchWait {
    /// The note, hidden until a switch has waited; `cancel` ends the switch.
    pub(crate) fn new(cancel: impl Fn() + 'static) -> Rc<Self> {
        let group = adw::PreferencesGroup::new();
        group.set_visible(false);
        let note = gtk::Label::builder()
            .label(gettextrs::gettext(
                "Waiting for permission to change the model…",
            ))
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let prompt = gtk::Label::builder()
            .label(gettextrs::gettext(
                "A password or fingerprint prompt may be waiting for you.",
            ))
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label"])
            .visible(false)
            .build();
        let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&note);
        text.append(&prompt);
        let button = gtk::Button::builder()
            .label(gettextrs::gettext("Cancel"))
            .valign(gtk::Align::Center)
            .build();
        button.connect_clicked(move |_| cancel());
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_margin_top(12);
        row.set_margin_bottom(12);
        row.set_margin_start(12);
        row.set_margin_end(12);
        row.append(&text);
        row.append(&button);
        let card = gtk::Frame::builder()
            .child(&row)
            .css_classes(["card"])
            .build();
        group.add(&card);
        Rc::new(Self {
            group,
            prompt,
            since: Cell::default(),
            ticker: RefCell::default(),
        })
    }

    pub(crate) fn group(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    /// A switch started or ended.
    pub(crate) fn set_switching(self: &Rc<Self>, on: bool) {
        if on == self.since.get().is_some() {
            return;
        }
        if !on {
            self.since.set(None);
            if let Some(ticker) = self.ticker.take() {
                ticker.remove();
            }
            self.show(Duration::ZERO, false);
            return;
        }
        self.since.set(Some(Instant::now()));
        let this = Rc::downgrade(self);
        let ticker = glib::timeout_add_local(Duration::from_millis(500), move || {
            let Some(this) = this.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match this.since.get() {
                Some(since) => {
                    this.show(since.elapsed(), true);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        self.ticker.replace(Some(ticker));
    }

    /// What a switch that has waited `waited` shows.
    fn show(&self, waited: Duration, switching: bool) {
        self.group.set_visible(switching && waited >= NOTE_AFTER);
        self.prompt.set_visible(switching && waited >= PROMPT_AFTER);
    }

    #[cfg(test)]
    pub(crate) fn shown(&self, waited: Duration) -> (bool, bool) {
        self.show(waited, true);
        (self.group.is_visible(), self.prompt.is_visible())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_comes_after_three_seconds_and_the_prompt_hint_after_thirty() {
        crate::ui::on_gtk_thread(|| {
            let wait = SwitchWait::new(|| {});
            assert_eq!(wait.shown(Duration::from_secs(0)), (false, false));
            assert_eq!(wait.shown(Duration::from_secs(2)), (false, false));
            assert_eq!(wait.shown(Duration::from_secs(5)), (true, false));
            assert_eq!(wait.shown(Duration::from_secs(35)), (true, true));
        });
    }
}
