//! Toasts that say why something failed. Their words can be selected, to
//! search for them or put them in a report.

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

/// Seconds an error stays: it is read and acted on, not glanced at. The
/// overlay keeps it longer while the pointer or the focus is on it.
const TIMEOUT: u32 = 10;

/// Seconds a toast that offers Undo stays: long enough to read, find the
/// button and reach it by keyboard, where libadwaita's default is 5.
const UNDO_TIMEOUT: u32 = 15;

/// The longest line, in characters, where the window has the room.
const LINE: i32 = 50;

/// Keep `label`'s lines short enough for the window. A toast is as high as
/// its text is at the width it would like, and is then cut to the window's
/// width at that height: text that wraps any further leaves the toast.
fn fit(label: &gtk::Label) {
    let pill = label.parent().and_then(|bin| bin.parent());
    let overlay = label.ancestor(adw::ToastOverlay::static_type());
    let (Some(pill), Some(overlay)) = (pill, overlay) else {
        return;
    };
    pill.add_css_class("error-toast");
    let wants = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Horizontal, -1).1;
    let room = overlay.width() - (wants(&pill) - wants(label.upcast_ref()));
    let metrics = label.pango_context().metrics(None, None);
    let character = metrics
        .approximate_char_width()
        .max(metrics.approximate_digit_width());
    let line = room * gtk::pango::SCALE / character.max(1);
    label.set_max_width_chars(line.clamp(1, LINE));
}

/// Mark an input the app refused: the error colour for the eye, the invalid
/// state for a screen reader, which the colour alone does not reach.
pub(crate) fn mark_invalid(widget: &impl IsA<gtk::Widget>, invalid: bool) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    if invalid {
        widget.add_css_class("error");
    } else {
        widget.remove_css_class("error");
    }
    widget.update_state(&[gtk::accessible::State::Invalid(if invalid {
        gtk::AccessibleInvalidState::True
    } else {
        gtk::AccessibleInvalidState::False
    })]);
}

/// A toast saying `said`, plain text, in full.
pub(crate) fn error_toast(said: &str) -> adw::Toast {
    let label = gtk::Label::builder()
        .label(said)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(LINE)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    // libadwaita reads out a toast's title, but not a custom one.
    label.connect_map(|label| {
        label.announce(&label.text(), gtk::AccessibleAnnouncementPriority::Medium);
    });
    label.add_tick_callback(|label, _| {
        fit(label);
        gtk::glib::ControlFlow::Continue
    });
    adw::Toast::builder()
        .custom_title(&label)
        .timeout(TIMEOUT)
        .build()
}

/// A toast saying `said` with an Undo button, kept longer than a plain one.
pub(crate) fn undo_toast(said: &str) -> adw::Toast {
    adw::Toast::builder()
        .title(said)
        .button_label(gettextrs::gettext("Undo"))
        .timeout(UNDO_TIMEOUT)
        .build()
}

/// Show `heading` as an error on `overlay`; its Details open the report.
pub(crate) fn report_toast(
    overlay: &adw::ToastOverlay,
    heading: String,
    summary: String,
    details: String,
) {
    let toast = error_toast(&heading);
    toast.set_button_label(Some(&gettextrs::gettext("Details")));
    toast.connect_button_clicked({
        let overlay = overlay.downgrade();
        move |_| {
            super::OperationErrorDialog::new(&heading, &summary, &details)
                .present(overlay.upgrade().as_ref());
        }
    });
    overlay.add_toast(toast);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_of_an_error_can_be_selected_and_are_shown_as_they_are() {
        crate::ui::on_gtk_thread(|| {
            adw::init().unwrap();
            let said = "Not added: Myna cannot save to <a & b>.txt";
            let toast = error_toast(said);
            let label = toast.custom_title().and_downcast::<gtk::Label>().unwrap();
            assert_eq!(label.text(), said);
            assert!(label.is_selectable());
            assert!(!label.is::<gtk::Editable>());
            assert!(label.wraps());
        });
    }

    #[test]
    fn a_refused_entry_is_marked_invalid_and_cleared_again() {
        crate::ui::on_gtk_thread(|| {
            adw::init().unwrap();
            let entry = gtk::Entry::new();
            mark_invalid(&entry, true);
            assert!(entry.has_css_class("error"));
            mark_invalid(&entry, false);
            assert!(!entry.has_css_class("error"));
        });
    }

    /// `said` in a toast over a `width` pixel window: what is cut off.
    fn cut_off(shot: &str, width: i32, details: bool) -> Vec<String> {
        use crate::processing_ui::tests::{pump, save_shot, settle_layout, shots_dir};
        let overlay = adw::ToastOverlay::new();
        overlay.set_child(Some(&gtk::Label::new(None)));
        let window = gtk::Window::builder()
            .default_width(width)
            .default_height(500)
            .child(&overlay)
            .build();
        crate::ui::register_resources();
        crate::app::install_appearance_policy(window.upcast_ref());
        window.present();
        settle_layout(&window);
        let toast = error_toast(
            "Not added: Myna cannot save to firefox-dictation-test.txt. The desktop's \
             file sharing is not working. Log out and back in, then try again.",
        );
        if details {
            toast.set_button_label(Some("Details"));
        }
        let label = toast.custom_title().and_downcast::<gtk::Label>().unwrap();
        overlay.add_toast(toast);
        settle_layout(&window);
        pump(500);
        if let Some(dir) = shots_dir() {
            save_shot(&window, &dir.join(format!("{shot}.png")));
        }
        let mut found = crate::ui::narrow::audit::broken_words(&label.parent().unwrap());
        let pill = label.parent().and_then(|bin| bin.parent()).unwrap();
        let (_, text) = label.layout().pixel_size();
        let at = label.compute_bounds(&pill).unwrap();
        let middle = f64::from(at.y() + at.height() / 2.0);
        let half = f64::from(text) / 2.0;
        let (top, bottom) = (middle - half, middle + half);
        if top < 0.0 || bottom > f64::from(pill.height()) {
            found.push(format!(
                "{shot}: text from {top} to {bottom} in a pill {} px high",
                pill.height()
            ));
        }
        if window.width() > width {
            found.push(format!("{shot}: the window grew to {} px", window.width()));
        }
        window.destroy();
        found
    }

    #[test]
    fn a_long_reason_stays_inside_its_toast() {
        crate::ui::on_gtk_thread(|| {
            adw::init().unwrap();
            let mut found = cut_off("error-toast-wide", 800, false);
            found.extend(cut_off("error-toast-narrow", 360, false));
            found.extend(cut_off("error-toast-details", 360, true));
            let settings = gtk::Settings::default().unwrap();
            let dpi = settings.gtk_xft_dpi();
            settings.set_gtk_xft_dpi(192 * 1024);
            found.extend(cut_off("error-toast-large", 360, false));
            settings.set_gtk_xft_dpi(dpi);
            assert_eq!(found, Vec::<String>::new());
        });
    }
}
