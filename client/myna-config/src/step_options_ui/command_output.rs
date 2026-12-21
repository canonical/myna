//! Readable command-output cells and their inline editor.

use gtk4 as gtk;
use libadwaita::prelude::*;
use myna_control::step_options as model;
use std::rc::Rc;

/// The cell of a column that holds what a command types: the text and
/// line breaks with its spacing in words until clicked, then a line of
/// text, a button for each line break and a switch for each thing it says
/// about its neighbours. A text that cannot be shown without changing is
/// edited as written.
pub(super) struct OutputCell {
    pub(super) root: gtk::Stack,
    entry: gtk::Entry,
    /// No space before, no space after, capital next; none for a text
    /// shown as written.
    switches: Vec<gtk::CheckButton>,
}

impl OutputCell {
    /// `changed` stores what Enter finishes, `left` what leaving the cell does.
    pub(super) fn new(
        raw: &str,
        label: &str,
        name: &str,
        changed: Rc<dyn Fn()>,
        left: Rc<dyn Fn()>,
    ) -> Self {
        use myna_graphs::command_output as co;
        let readable = co::readable(raw);
        let (marks, body) = match &readable {
            Some(line) => co::split_marks(line),
            None => (co::Marks::default(), raw.to_owned()),
        };
        let entry = gtk::Entry::builder()
            .text(&body)
            .hexpand(true)
            .width_chars(8)
            .build();
        entry.set_widget_name(&format!("{name}-entry"));
        entry.update_property(&[gtk::accessible::Property::Label(label)]);
        let root = gtk::Stack::builder()
            .hhomogeneous(false)
            .vhomogeneous(false)
            .hexpand(true)
            .build();
        let view = gtk::Button::builder().halign(gtk::Align::Fill).build();
        view.add_css_class("flat");
        view.set_tooltip_text(Some(&gettextrs::gettext("Edit")));
        root.add_named(&view, Some("view"));
        let edit = gtk::Box::new(gtk::Orientation::Vertical, 4);
        edit.append(&entry);
        let mut switches = Vec::new();
        if readable.is_some() {
            let flags = Self::switches(name, marks, &mut switches);
            edit.append(&Self::inserts(&entry, &flags));
        }
        root.add_named(&edit, Some("edit"));
        let this = Self {
            root,
            entry,
            switches,
        };
        let show = {
            let (root, view, this) = (this.root.clone(), view.clone(), this.parts());
            let label = label.to_owned();
            Rc::new(move || {
                view.set_child(Some(&Self::chips(&this(), &label, &view)));
                root.set_visible_child_name("view");
            })
        };
        show();
        view.connect_clicked({
            let (root, entry) = (this.root.clone(), this.entry.clone());
            move |_| {
                root.set_visible_child_name("edit");
                entry.grab_focus_without_selecting();
            }
        });
        let leave = gtk::EventControllerFocus::new();
        leave.connect_leave({
            let (root, show) = (this.root.clone(), Rc::clone(&show));
            move |_| {
                if root.visible_child_name().as_deref() == Some("edit") {
                    left();
                    show();
                }
            }
        });
        edit.add_controller(leave);
        this.entry.connect_activate(move |_| {
            changed();
            show();
        });
        this
    }

    /// What the cell holds now, as its readable line and whether that is
    /// the data file's text as written.
    fn parts(&self) -> impl Fn() -> (String, bool) + use<> {
        let (entry, switches) = (self.entry.clone(), self.switches.clone());
        move || {
            let text = entry.text().to_string();
            if switches.is_empty() {
                return (text, true);
            }
            let on = |at: usize| switches.get(at).is_some_and(CheckButtonExt::is_active);
            let marks = myna_graphs::command_output::Marks {
                before: on(0),
                after: on(1),
                capital: on(2),
            };
            (myna_graphs::command_output::join_marks(marks, &text), false)
        }
    }

    /// What the cell holds as the data file writes it.
    pub(super) fn value(&self) -> String {
        match self.parts()() {
            (text, true) => text,
            (line, false) => myna_graphs::command_output::from_readable(&line),
        }
    }

    /// The switches for what a command says about its neighbours, named
    /// `<name>-before`, `-after` and `-capital`.
    fn switches(
        name: &str,
        marks: myna_graphs::command_output::Marks,
        made: &mut Vec<gtk::CheckButton>,
    ) -> Vec<gtk::CheckButton> {
        use myna_graphs::command_output::Part;
        let each = [
            ("before", marks.before, Part::JoinPrevious),
            ("after", marks.after, Part::JoinNext),
            ("capital", marks.capital, Part::Capitalise),
        ];
        for (suffix, on, part) in each {
            let words = model::part_chip(&part).map(|(_, words)| words);
            let check = gtk::CheckButton::builder()
                .label(words.unwrap_or_default())
                .active(on)
                .focus_on_click(false)
                .build();
            check.set_widget_name(&format!("{name}-{suffix}"));
            made.push(check);
        }
        made.clone()
    }

    /// What is typed as the view shows it: the text and a chip for each
    /// line break, then the spacing in words.
    fn chips(line: &(String, bool), label: &str, owner: &gtk::Button) -> gtk::Widget {
        use myna_graphs::command_output as co;
        let (text, plain) = line;
        let flow = gtk::Box::builder()
            .spacing(4)
            .halign(gtk::Align::Start)
            .build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
        column.set_halign(gtk::Align::Start);
        column.append(&flow);
        if text.is_empty() {
            let blank = gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build();
            flow.append(&blank);
            owner.update_property(&[gtk::accessible::Property::Label(label)]);
            return column.upcast();
        }
        let raw = if *plain {
            text.clone()
        } else {
            co::from_readable(text)
        };
        let (marks, body) = if *plain {
            (co::Marks::default(), text.clone())
        } else {
            co::split_marks(text)
        };
        let parts = if *plain {
            vec![co::Part::Text(body)]
        } else {
            co::parse_readable(&body)
        };
        for part in &parts {
            let widget = match model::part_chip(part) {
                None => {
                    let co::Part::Text(text) = part else { continue };
                    gtk::Label::builder()
                        .label(text)
                        .xalign(0.0)
                        .css_classes(["output-text"])
                        .build()
                }
                Some((glyph, name)) => {
                    let chip = gtk::Label::builder()
                        .label(glyph)
                        .css_classes(["output-chip"])
                        .tooltip_text(&name)
                        .build();
                    chip.update_property(&[gtk::accessible::Property::Label(&name)]);
                    chip
                }
            };
            flow.append(&widget);
        }
        let words = model::mark_words(marks);
        if !words.is_empty() {
            let note = gtk::Label::builder()
                .label(&words)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(30)
                .css_classes(["dim-label", "caption"])
                .build();
            column.append(&note);
        }
        let spoken = format!("{label}: {}", model::output_spoken(&raw));
        owner.update_property(&[gtk::accessible::Property::Label(&spoken)]);
        column.upcast()
    }

    /// The buttons that put a line break into the line being edited, and
    /// the switches for the spacing, wrapped to the column's width.
    fn inserts(entry: &gtk::Entry, switches: &[gtk::CheckButton]) -> gtk::Widget {
        use myna_graphs::command_output as co;
        let bar = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(8)
            .row_spacing(4)
            .min_children_per_line(1)
            .max_children_per_line(5)
            .homogeneous(false)
            .focusable(false)
            .build();
        for part in [co::Part::NewLine, co::Part::Paragraph] {
            let Some((glyph, name)) = model::part_chip(&part) else {
                continue;
            };
            let button = gtk::Button::builder()
                .label(format!("{glyph} {name}"))
                .focus_on_click(false)
                .build();
            button.add_css_class("output-chip");
            crate::processing_ui::name_button(&button, &name);
            let entry = entry.clone();
            button.connect_clicked(move |_| {
                let glyph = co::to_readable(std::slice::from_ref(&part));
                let mut at = entry.position();
                entry.insert_text(&glyph, &mut at);
                entry.set_position(at);
            });
            bar.append(
                &gtk::FlowBoxChild::builder()
                    .child(&button)
                    .focusable(false)
                    .build(),
            );
        }
        for check in switches {
            bar.append(
                &gtk::FlowBoxChild::builder()
                    .child(check)
                    .focusable(false)
                    .build(),
            );
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(false)
            .child(&bar)
            .build();
        scroll.upcast()
    }
}
