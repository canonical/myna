//! Words stay whole in a narrow window: no label ellipsizes and none breaks
//! inside a word, whatever the text size.
//!
//! Libadwaita sets its own labels to ellipsize (group titles, the value of
//! a combo row, tab titles) or to wrap at any character (a row's title), and
//! so do many of ours. A label cannot be told otherwise from CSS, so every
//! window sweeps its labels after each layout and sets the two properties
//! that keep a word whole: no ellipsis, and wrapping at word boundaries.
//! A label that neither ellipsizes nor wraps is left as its owner made it.

use gtk::pango;
use gtk::prelude::*;
use gtk4 as gtk;

/// Keep every label under `window` whole, for as long as it lives.
pub fn install(window: &impl IsA<gtk::Widget>) {
    let window = window.as_ref();
    let hook = |window: &gtk::Widget| {
        let Some(clock) = window.frame_clock() else {
            return;
        };
        let window = window.downgrade();
        clock.connect_layout(move |_| {
            if let Some(window) = window.upgrade() {
                sweep(&window);
            }
        });
    };
    if window.is_realized() {
        hook(window);
    } else {
        window.connect_realize(hook);
    }
}

/// Set every label under `root` to keep its words whole.
pub fn sweep(root: &gtk::Widget) {
    if let Some(label) = root.downcast_ref::<gtk::Label>() {
        keep_whole(label);
    } else if let Some(view) = root.downcast_ref::<gtk::TextView>() {
        if matches!(
            view.wrap_mode(),
            gtk::WrapMode::Char | gtk::WrapMode::WordChar
        ) {
            view.set_wrap_mode(gtk::WrapMode::Word);
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        sweep(&widget);
        child = widget.next_sibling();
    }
}

/// The style class of text that is copied as written, a command to paste
/// in a settings dialog: it may break anywhere once it outgrows the window.
/// Set on the label, or on the row whose subtitle it is.
pub const VERBATIM: &str = "verbatim";

/// Whether `label` holds verbatim text.
pub fn is_verbatim(label: &gtk::Label) -> bool {
    label.has_css_class(VERBATIM)
        || (label.has_css_class("subtitle")
            && std::iter::successors(label.parent(), |widget| widget.parent())
                .any(|widget| widget.has_css_class(VERBATIM)))
}

fn keep_whole(label: &gtk::Label) {
    if is_verbatim(label) {
        if label.ellipsize() != pango::EllipsizeMode::None {
            label.set_ellipsize(pango::EllipsizeMode::None);
        }
        if label.wraps() && label.wrap_mode() != pango::WrapMode::WordChar {
            label.set_wrap_mode(pango::WrapMode::WordChar);
        }
        return;
    }
    if label.ellipsize() != pango::EllipsizeMode::None {
        label.set_ellipsize(pango::EllipsizeMode::None);
        label.set_wrap(true);
    }
    if label.wraps() && label.wrap_mode() != pango::WrapMode::Word {
        label.set_wrap_mode(pango::WrapMode::Word);
    }
}

/// What a narrow window must never show, read off the laid-out labels.
#[cfg(test)]
pub(crate) mod audit {
    use gtk::prelude::*;
    use gtk4 as gtk;

    /// The widgets under `root`.
    fn descendants(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let mut child = root.first_child();
        while let Some(widget) = child {
            out.push(widget.clone());
            descendants(&widget, out);
            child = widget.next_sibling();
        }
    }

    fn describe(label: &gtk::Label) -> String {
        let text: String = label.text().chars().take(40).collect();
        format!(
            "{} {text:?} (wrap {} {:?}, lines {}, width-chars {}, single-line {}, in {})",
            label.type_().name(),
            label.wraps(),
            label.wrap_mode(),
            label.lines(),
            label.width_chars(),
            label.is_single_line_mode(),
            label
                .ancestor(gtk::Window::static_type())
                .map_or_else(String::new, |w| w.type_().name().to_owned()),
        )
    }

    /// Every shown label under `root` that ellipsizes, or whose laid-out
    /// lines start inside a word. Pango starts a line after a space or a
    /// hyphen when it breaks at a word, and anywhere when it cannot.
    pub(crate) fn broken_words(root: &gtk::Widget) -> Vec<String> {
        let mut widgets = vec![root.clone()];
        descendants(root, &mut widgets);
        let mut found = Vec::new();
        for widget in widgets.iter().filter(|w| w.is_mapped()) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                if super::is_verbatim(label) {
                    continue;
                }
                if label.ellipsize() != gtk::pango::EllipsizeMode::None {
                    found.push(format!("ellipsizes: {}", describe(label)));
                    continue;
                }
                let layout = label.layout();
                if layout.is_ellipsized() {
                    found.push(format!("is ellipsized: {}", describe(label)));
                    continue;
                }
                let text = layout.text();
                for line in layout.lines_readonly() {
                    let start = line.start_index() as usize;
                    let before = text.get(..start).and_then(|t| t.chars().last());
                    if before.is_some_and(|c| !c.is_whitespace() && c != '-') {
                        found.push(format!("breaks a word: {}", describe(label)));
                        break;
                    }
                }
            } else if let Some(view) = widget.downcast_ref::<gtk::TextView>() {
                if matches!(
                    view.wrap_mode(),
                    gtk::WrapMode::Char | gtk::WrapMode::WordChar
                ) {
                    found.push(format!("text view breaks words: {:?}", view.type_().name()));
                }
            }
        }
        found
    }
}
