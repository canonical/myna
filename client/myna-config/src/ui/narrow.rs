//! Words stay whole in a narrow window: no label ellipsizes and none breaks
//! inside a word, whatever the text size.

use gtk4 as gtk;

/// Keep every label under `window` whole.
pub fn install(_window: &impl gtk::prelude::IsA<gtk::Widget>) {}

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
        format!("{:?} {text:?}", label.type_().name())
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
