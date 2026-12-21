//! The `list` editor view: one row per step, with its target, switch and
//! buttons. What it shows and what its controls change is `graph_edit`'s.

use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::graph_editor_ui::edit;
use crate::processing_ui::ProcessingUi;
use myna_control::graph_edit::{Edit, Install, ShownStep};

/// A row for each of graph `id`'s `steps`, or with `output` of that
/// output's own steps, which can be switched and aimed at another language
/// but not moved or removed.
pub(crate) fn rows(
    ui: &Rc<ProcessingUi>,
    id: &str,
    output: Option<usize>,
    steps: Vec<ShownStep>,
) -> Vec<adw::PreferencesRow> {
    // A step without settings keeps their room, so the switches line up.
    let settings = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    let rows = steps.into_iter().enumerate();
    rows.map(|(index, step)| step_row(ui, id, output, index, step, &settings))
        .collect()
}

/// A step's row: a combo of its targets when it has one, else a plain row.
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
fn step_row(
    ui: &Rc<ProcessingUi>,
    id: &str,
    output: Option<usize>,
    index: usize,
    step: ShownStep,
    settings_room: &gtk::SizeGroup,
) -> adw::PreferencesRow {
    // Makes the edit a control asks for.
    let send = || {
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |change| {
            let change = match output {
                Some(index) => Edit::Output {
                    index,
                    edit: Box::new(change),
                },
                None => change,
            };
            edit(&ui, &id, change);
        }
    };
    let scope = output.map_or(String::new(), |o| format!("output-{o}-"));
    let shown_on = step.shown_on();
    let row: adw::ActionRow = match step.targets {
        Some(targets) => {
            let names = targets.names();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let combo = adw::ComboRow::builder()
                .title(&step.title)
                .subtitle(&step.status)
                .model(&gtk::StringList::new(&names))
                .enable_search(true)
                .expression(gtk::PropertyExpression::new(
                    gtk::StringObject::static_type(),
                    None::<gtk::Expression>,
                    "string",
                ))
                .build();
            combo.set_selected(u32::try_from(targets.selected).unwrap_or(0));
            keep_value_whole(&combo, large_text());
            combo.set_widget_name(&format!("{scope}step-{index}-to"));
            let send = send();
            combo.connect_selected_notify(move |combo| {
                if let Some(to) = usize::try_from(combo.selected())
                    .ok()
                    .and_then(|i| targets.tags.get(i))
                    .cloned()
                {
                    send(Edit::Target { step: index, to });
                }
            });
            combo.upcast()
        }
        None => adw::ActionRow::builder()
            .title(&step.title)
            .subtitle(&step.status)
            .build(),
    };
    row.set_use_markup(false);
    if output.is_some() {
        nest(&row);
    }
    // Everything a row ends in, which stacks under its text when narrow.
    let mut ends: Vec<gtk::Widget> = Vec::new();
    if let Some(install) = step.install {
        ends.push(install_widget(ui, &step.title, None, install));
    }

    let switch = gtk::Switch::builder()
        .active(shown_on)
        .sensitive(!step.cannot_run)
        .valign(gtk::Align::Center)
        .tooltip_text(gettextrs::gettext("Use This Step"))
        .name(format!("{scope}step-{index}-on"))
        .build();
    switch.connect_active_notify({
        let send = send();
        move |switch| {
            send(Edit::Switch {
                step: index,
                on: switch.is_active(),
            });
        }
    });
    if step.cannot_run {
        dim_text(row.upcast_ref());
        crate::processing_ui::describe(switch.upcast_ref(), &step.status);
    }
    if let Some(request) = &step.request {
        ask_link(&row, &step.status, request);
    }
    ends.push(switch.clone().upcast());
    if step.has_settings && output.is_none() {
        let settings = gtk::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text(gettextrs::gettext("Settings"))
            .valign(gtk::Align::Center)
            .name(format!("{scope}step-{index}-settings"))
            .build();
        settings.add_css_class("flat");
        // TRANSLATORS: a button's name; {step} is a processing step such as "Tidy up speech".
        let name = gettextrs::gettext("Settings for {step}").replace("{step}", &step.title);
        crate::processing_ui::name_button(&settings, &name);
        settings.connect_clicked({
            let (ui, id) = (Rc::downgrade(ui), id.to_owned());
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::step_options_ui::open(&ui, &id, index);
                }
            }
        });
        settings_room.add_widget(&settings);
        ends.push(settings.upcast());
    } else {
        let room = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        settings_room.add_widget(&room);
        ends.push(room.upcast());
    }
    if output.is_some() {
        place_ends(&row, ends);
        return row.upcast();
    }
    let mut button = |icon: &str, tooltip: String, name: &str, sensitive: bool, change: Edit| {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(&tooltip)
            .valign(gtk::Align::Center)
            .sensitive(sensitive)
            .name(format!("{scope}step-{index}-{name}"))
            .build();
        button.add_css_class("flat");
        button.update_property(&[gtk::accessible::Property::Label(&tooltip)]);
        let send = send();
        button.connect_clicked(move |_| send(change.clone()));
        ends.push(button.upcast());
    };
    button(
        "go-up-symbolic",
        gettextrs::gettext("Move Up"),
        "up",
        step.can_move_up,
        Edit::Move {
            from: index,
            to: index.saturating_sub(1),
        },
    );
    button(
        "go-down-symbolic",
        gettextrs::gettext("Move Down"),
        "down",
        step.can_move_down,
        Edit::Move {
            from: index,
            to: index + 1,
        },
    );
    button(
        "user-trash-symbolic",
        gettextrs::gettext("Remove"),
        "remove",
        true,
        Edit::Remove(index),
    );
    place_ends(&row, ends);
    row.upcast()
}

/// A step row's controls: beside its text, wrapping among themselves, while
/// the row is wide, and under it when it is narrow.
fn place_ends(row: &adw::ActionRow, ends: Vec<gtk::Widget>) {
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(8)
        .valign(gtk::Align::Center)
        .build();
    for end in ends {
        flow.append(&end);
    }
    crate::ui::narrow::stack_when_narrow(row, &[flow.upcast()], |_| {});
}

/// Whether text is scaled enough that a value beside a title would be cut.
pub(crate) fn large_text() -> bool {
    gtk::Settings::default().is_some_and(|s| myna_control::graphs_view::large_text(s.gtk_xft_dpi()))
}

/// A combo row whose chosen value is never cut: at large text the value
/// moves under the title, where it wraps, and what the subtitle said joins
/// the title.
pub(crate) fn keep_value_whole(combo: &adw::ComboRow, large: bool) {
    if !large {
        return;
    }
    if let Some(status) = combo.subtitle().filter(|s| !s.is_empty()) {
        combo.set_title(&format!("{} · {status}", combo.title()));
    }
    combo.set_title_lines(0);
    combo.set_use_subtitle(true);
    let value = combo
        .selected_item()
        .and_downcast::<gtk::StringObject>()
        .map(|item| item.string());
    combo.set_subtitle(value.as_deref().unwrap_or_default());
}

/// Mark `row` as belonging to the output row above it: its content starts
/// further in.
pub(crate) fn nest(row: &impl IsA<adw::PreferencesRow>) {
    let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    space.set_size_request(18, -1);
    if let Some(row) = row.dynamic_cast_ref::<adw::ActionRow>() {
        row.add_prefix(&space);
    }
}

/// Fade a row's title and subtitle, which its controls do not share: its
/// buttons stay as readable as any.
fn dim_text(widget: &gtk::Widget) {
    if widget.downcast_ref::<gtk::Label>().is_some()
        && (widget.has_css_class("title") || widget.has_css_class("subtitle"))
    {
        widget.set_opacity(0.55);
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        dim_text(&next);
        child = next.next_sibling();
    }
}

/// Turn the end of a step's subtitle into a link that opens the web page
/// asking a plugin for the language: "Cannot run on X · Ask for it".
fn ask_link(row: &adw::ActionRow, status: &str, request: &myna_control::addons::LanguageRequest) {
    let named = myna_control::graphs_view::ask_for_named(&request.step, &request.language);
    let link = format!(
        "<a href=\"{}\" title=\"{}\">{}</a>",
        glib::markup_escape_text(&request.url),
        glib::markup_escape_text(&named),
        glib::markup_escape_text(&myna_control::graphs_view::ask_for_it()),
    );
    row.set_use_markup(true);
    row.set_subtitle(&format!(
        "<span alpha=\"60%\">{} \u{b7}</span> {link}",
        glib::markup_escape_text(status)
    ));
    if let Some(label) = subtitle_label(row.upcast_ref()) {
        label.set_opacity(1.0);
        label.add_css_class("ask-link");
        crate::processing_ui::describe(
            label.upcast_ref(),
            &myna_control::graphs_view::ask_for_described(&request.step, &request.language),
        );
        label.connect_activate_link(|label, url| {
            crate::processing_ui::open_web(label.upcast_ref(), url);
            glib::Propagation::Stop
        });
    }
}

fn subtitle_label(widget: &gtk::Widget) -> Option<gtk::Label> {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        if label.has_css_class("subtitle") {
            return Some(label.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(found) = subtitle_label(&next) {
            return Some(found);
        }
        child = next.next_sibling();
    }
    None
}

/// The button that installs what a step needs, or a spinner while its
/// add-on's install runs.
pub(crate) fn install_button(
    ui: &Rc<ProcessingUi>,
    row: &adw::ActionRow,
    step: &str,
    setup: Option<&str>,
    install: Install,
) {
    row.add_suffix(&install_widget(ui, step, setup, install));
}

/// [`install_button`]'s widget, for a row that places its own controls.
pub(crate) fn install_widget(
    ui: &Rc<ProcessingUi>,
    step: &str,
    setup: Option<&str>,
    install: Install,
) -> gtk::Widget {
    if let Some(status) = ui.step_status(&install.provider, step) {
        return status;
    }
    if !crate::ui::capabilities::can_install_providers() {
        return crate::ui::capabilities::not_installed().upcast();
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .build();
    // TRANSLATORS: {step} is a processing step, such as "Translate".
    let name = match setup {
        // TRANSLATORS: {step} is a processing step such as "Translate", {setup}
        // the setup it is listed under. A button's name for screen readers.
        Some(setup) => gettextrs::gettext("Install {step} for {setup}")
            .replace("{step}", step)
            .replace("{setup}", setup),
        None => gettextrs::gettext("Install {step}").replace("{step}", step),
    };
    crate::processing_ui::name_button(&button, &name);
    button.connect_clicked({
        let (ui, step) = (Rc::downgrade(ui), step.to_owned());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.run_install(&step, install.clone());
            }
        }
    });
    button.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_large_text_the_value_moves_under_the_title_and_wraps() {
        crate::ui::on_gtk_thread(|| {
            let combo = adw::ComboRow::builder()
                .title("Translate")
                .subtitle("Reads English")
                .model(&gtk::StringList::new(&["Français"]))
                .build();
            keep_value_whole(&combo, false);
            assert!(!combo.uses_subtitle(), "normal text: the value is beside");
            keep_value_whole(&combo, true);
            assert!(combo.uses_subtitle());
            assert_eq!(combo.title(), "Translate · Reads English");
            assert_eq!(combo.title_lines(), 0);
            assert_eq!(combo.subtitle().as_deref(), Some("Français"), "the value");
        });
    }

    #[test]
    fn a_nested_row_starts_further_in() {
        crate::ui::on_gtk_thread(|| {
            let (plain, nested) = (adw::ActionRow::new(), adw::ActionRow::new());
            nest(&nested);
            let width = |row: &adw::ActionRow| {
                let mut all = Vec::new();
                crate::processing_ui::tests::all(row.upcast_ref(), &mut all);
                all.iter().any(|w| w.width_request() == 18)
            };
            assert!(width(&nested));
            assert!(!width(&plain));
        });
    }

    #[test]
    fn the_switches_line_up_with_and_without_settings() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) =
                crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
            let step = |has_settings| ShownStep {
                title: "Step".into(),
                state: myna_control::step_view::State::Ready,
                status: "Reads English".into(),
                on: true,
                targets: None,
                can_move_up: true,
                can_move_down: true,
                install: None,
                cannot_run: false,
                request: None,
                has_settings,
                changed: false,
            };
            let list = gtk::ListBox::new();
            for row in rows(&ui, "g", None, vec![step(true), step(false), step(true)]) {
                list.append(&row);
            }
            let window = gtk::Window::builder()
                .child(&list)
                .default_width(800)
                .build();
            window.present();
            while glib::MainContext::default().iteration(false) {}
            let x = |index: usize| {
                let name = format!("step-{index}-on");
                let switch = crate::graph_editor_ui::find_named(list.upcast_ref(), &name)
                    .expect("the switch");
                switch
                    .compute_point(&list, &gtk::graphene::Point::zero())
                    .unwrap()
                    .x()
            };
            assert_eq!(
                x(1),
                x(0),
                "a step without settings keeps its switch in line"
            );
            assert_eq!(x(2), x(0));
            window.destroy();
        });
    }

    #[test]
    fn the_request_is_a_link_in_the_subtitle_not_a_button() {
        crate::ui::on_gtk_thread(|| {
            let row = adw::ActionRow::builder()
                .title("Spoken punctuation")
                .build();
            let request = myna_control::addons::LanguageRequest {
                plugin: "Writing Tools".into(),
                step: "Spoken punctuation".into(),
                language: "فارسی".into(),
                tag: "fa".into(),
                url: "https://github.com/o/r/issues/new?a=1&b=2".into(),
            };
            ask_link(&row, "Cannot run on <فارسی>", &request);
            let label = subtitle_label(row.upcast_ref()).expect("the subtitle label");
            assert!(label.has_css_class("subtitle"));
            assert!(label.has_css_class("ask-link"), "CSS lifts the dimming");
            assert!(label.uses_markup());
            assert_eq!(
                label.text(),
                "Cannot run on <فارسی> \u{b7} Ask for it",
                "the status is shown as typed, not read as markup"
            );
            let markup = label.label();
            assert!(markup.contains("a=1&amp;b=2"), "{markup}");
            assert!(markup.contains("<a href=\"https://github.com/o/r/issues/new"));
            assert!(markup.ends_with(">Ask for it</a>"), "{markup}");
            let mut buttons = 0;
            let mut stack = vec![row.upcast::<gtk::Widget>()];
            while let Some(w) = stack.pop() {
                buttons += usize::from(w.is::<gtk::Button>());
                let mut c = w.first_child();
                while let Some(n) = c {
                    c = n.next_sibling();
                    stack.push(n);
                }
            }
            assert_eq!(buttons, 0);
        });
    }
}
