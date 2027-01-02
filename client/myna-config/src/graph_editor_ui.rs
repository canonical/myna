//! A setup's page, for making one and for changing it later: its name,
//! then its input, speech model, steps (optional, one row each, see
//! `step_list_view`) and outputs, in the order they run. Steps are added
//! on the Add Step page. Every change is written at once.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_graphs::graphs::{Graph, Kind, Sink};

use crate::add_step_ui::AddStep;
use crate::graphs_ui;
use crate::processing_ui::{ProcessingUi, name_button};
use crate::step_list_view;
use myna_control::engine_row;
use myna_control::graph_edit::{self, Edit};
use myna_control::graphs_view;

/// An open editor: the graph it edits and the groups its parts fill. One
/// can be left open on each tab.
pub struct Editor {
    pub id: String,
    pub(crate) page: adw::NavigationPage,
    name: adw::EntryRow,
    named: adw::PreferencesGroup,
    resetting: adw::PreferencesGroup,
    input: adw::PreferencesGroup,
    model: adw::PreferencesGroup,
    outputs: adw::PreferencesGroup,
    steps: adw::PreferencesGroup,
    /// What each group holds now, so a refresh can take it out.
    shown: RefCell<Vec<(adw::PreferencesGroup, adw::PreferencesRow)>>,
    rows: RefCell<Vec<adw::PreferencesRow>>,
    /// The Add Step page, refilled with the steps.
    adding: Rc<AddStep>,
    /// Said when no step switched on can run.
    idle: adw::PreferencesGroup,
    banner: adw::Banner,
    /// True while `name.connect_changed` is writing a rename so `refresh()`
    /// updates only the page title without tearing down rows or stealing focus.
    renaming: Rc<std::cell::Cell<bool>>,
    /// A refresh came while a menu was open and is made once it closes.
    waiting: std::cell::Cell<bool>,
}

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor").finish_non_exhaustive()
    }
}

/// Push the editor of graph `id`.
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
pub fn open(ui: &Rc<ProcessingUi>, id: &str) {
    let Some(graph) = ui.processing().graph(id).cloned() else {
        return;
    };
    let name = adw::EntryRow::builder()
        .title(gettextrs::gettext("Name"))
        .text(&graph.name)
        .build();
    name.set_widget_name("graph-name");
    let renaming = Rc::new(std::cell::Cell::new(false));
    name.connect_changed({
        let (ui, id, renaming) = (Rc::downgrade(ui), id.to_owned(), Rc::clone(&renaming));
        move |entry| {
            let name = entry.text().to_string();
            if !name.trim().is_empty()
                && ui
                    .upgrade()
                    .is_some_and(|ui| ui.processing().graph(&id).is_some_and(|g| g.name != name))
            {
                renaming.set(true);
                edit(&ui, &id, Edit::Rename(name));
                renaming.set(false);
            }
        }
    });
    let named = adw::PreferencesGroup::new();
    named.add(&name);

    let part = |title: String| adw::PreferencesGroup::builder().title(title).build();
    let input = part(gettextrs::gettext("1. Input"));
    let model = part(gettextrs::gettext("2. Speech model"));
    let outputs = part(gettextrs::gettext("4. Outputs"));

    let add = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label(gettextrs::gettext("Add"))
                .build(),
        )
        .valign(gtk::Align::Center)
        .build();
    add.add_css_class("flat");
    add.set_widget_name("add-step");
    // AdwButtonContent names its button after its label once the button is
    // shown, so the name is given again then.
    let step = gettextrs::gettext("Add Step");
    name_button(&add, &step);
    add.connect_map(move |button| name_button(button, &step));
    let adding = AddStep::new(ui, id);
    add.connect_clicked({
        let (ui, adding) = (Rc::downgrade(ui), Rc::downgrade(&adding));
        move |_| {
            if let (Some(ui), Some(adding)) = (ui.upgrade(), adding.upgrade()) {
                adding.reset();
                ui.nav().push(&adding.page);
            }
        }
    });
    let steps = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("3. Steps (optional)"))
        .description(gettextrs::gettext(
            "Each step works on what the one above it wrote.",
        ))
        .header_suffix(&add)
        .build();

    let delete = gtk::Button::builder()
        .label(gettextrs::gettext("Delete Setup"))
        .halign(gtk::Align::Center)
        .build();
    delete.add_css_class("destructive-action");
    delete.add_css_class("pill");
    delete.connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.nav().pop();
                ui.delete(&id);
            }
        }
    });
    let reset = gtk::Button::builder()
        .label(gettextrs::gettext("Reset to how it shipped"))
        .name("reset-setup")
        .halign(gtk::Align::Center)
        .build();
    reset.add_css_class("pill");
    crate::kind_tabs::wrap_label(&reset);
    reset.connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                let mut processing = ui.processing();
                if let Some(graph) = processing.graph_mut(&id) {
                    graph.reset();
                    let said = gettextrs::gettext("{setup} reset")
                        .replace("{setup}", &graphs_view::name(graph));
                    ui.write(&processing);
                    ui.toast(adw::Toast::new(&said));
                    if let Some(editor) = ui.editor() {
                        editor.name.grab_focus();
                    }
                }
            }
        }
    });
    let resetting = adw::PreferencesGroup::new();
    resetting.add(&reset);
    let deleting = adw::PreferencesGroup::new();
    deleting.add(&delete);

    let banner = adw::Banner::builder().use_markup(false).build();
    let idle = adw::PreferencesGroup::new();
    idle.add(&banner);
    idle.set_visible(false);

    let content = adw::PreferencesPage::new();
    content.add(&idle);
    content.add(&named);
    content.add(&input);
    content.add(&model);
    content.add(&steps);
    content.add(&outputs);
    content.add(&resetting);
    content.add(&deleting);
    let page = crate::processing_ui::subpage(&graph.name, &content);
    // Hidden by a page pushed over it too; only gone once off the stack.
    page.connect_hidden({
        let ui = Rc::downgrade(ui);
        move |page| {
            let Some(ui) = ui.upgrade() else { return };
            if ui.pushed(page) {
                return;
            }
            ui.editors.borrow_mut().retain(|e| &e.page != page);
        }
    });
    ui.editors.borrow_mut().push(Rc::new(Editor {
        id: id.to_owned(),
        page: page.clone(),
        name: name.clone(),
        named,
        resetting,
        input,
        model,
        outputs,
        steps,
        shown: RefCell::default(),
        rows: RefCell::default(),
        adding,
        idle,
        banner,
        renaming,
        waiting: std::cell::Cell::default(),
    }));
    ui.nav().push(&page);
    refresh(ui);
    // On the first choice, not the name: a stray keystroke renames nothing.
    // This can run late on a busy machine: a caret put in Name by then stays.
    gtk::glib::idle_add_local_once(move || {
        let focus = page.root().and_then(|root| RootExt::focus(&root));
        if focus.is_some_and(|f| f.is_ancestor(&name)) && name.selection_bounds().is_none() {
            return;
        }
        name.select_region(0, 0);
        for part in ["setup-on", "trigger", "input", "choose-file", "model"] {
            if find_named(page.upcast_ref(), part).is_some_and(|widget| widget.grab_focus()) {
                break;
            }
        }
    });
}

/// Make `change` to graph `id` and write it.
pub fn edit(ui: &Weak<ProcessingUi>, id: &str, change: Edit) {
    let Some(ui) = ui.upgrade() else { return };
    let mut processing = ui.processing();
    if graph_edit::apply(&mut processing, id, change) {
        ui.write(&processing);
    }
}

/// Show each open editor's graph as stored, on whichever tab it was left.
pub fn refresh(ui: &Rc<ProcessingUi>) {
    let editors = ui.editors.borrow().clone();
    for editor in editors {
        refresh_one(ui, &editor);
    }
}

/// Show `editor`'s graph as stored; close it once the graph is gone.
fn refresh_one(ui: &Rc<ProcessingUi>, editor: &Rc<Editor>) {
    let Some(graph) = ui.processing().graph(&editor.id).cloned() else {
        ui.close(&editor.page);
        return;
    };
    editor.page.set_title(&graph.name);
    editor.resetting.set_visible(graph.modified());
    // Only focus on this page: another editor's parts have the same names.
    let focused = editor
        .page
        .root()
        .and_then(|root| GtkWindowExt::focus(root.downcast_ref::<gtk::Window>()?))
        .filter(|widget| widget.is_ancestor(&editor.page))
        .and_then(|widget| named_part(&widget));
    // Never tear down rows or re-grab focus while typing in Name (covers both
    // synchronous edits and asynchronous GKeyfileSettingsBackend reloads).
    // Never skip initial population (`shown` empty).
    if !editor.shown.borrow().is_empty()
        && (editor.renaming.get() || focused.as_deref() == Some("graph-name"))
    {
        return;
    }
    if let Some(menu) = open_menu(editor) {
        if !editor.waiting.replace(true) {
            let (ui, editor) = (Rc::downgrade(ui), Rc::downgrade(editor));
            menu.connect_visible_notify(move |menu| {
                if menu.is_visible() {
                    return;
                }
                let (ui, editor) = (Weak::clone(&ui), Weak::clone(&editor));
                // Not inside the menu's own signal: the refresh drops it.
                gtk::glib::idle_add_local_once(move || {
                    if let (Some(ui), Some(editor)) = (ui.upgrade(), editor.upgrade())
                        && editor.waiting.replace(false)
                    {
                        refresh_one(&ui, &editor);
                    }
                });
            });
        }
        return;
    }

    if editor.name.text() != graph.name {
        editor.name.set_text(&graph.name);
    }
    for (group, row) in editor.shown.borrow_mut().drain(..) {
        group.remove(&row);
    }
    for row in editor.rows.borrow_mut().drain(..) {
        editor.steps.remove(&row);
    }
    let world = ui.world();
    let hearing = ui.hearing(&graph, &world);
    let shown = graph_edit::steps(&graph, &hearing, &world, |snaps| {
        ui.reaches_network(snaps.iter())
    });
    let idle = graph_edit::idle(&shown, &hearing);
    editor.idle.set_visible(idle.is_some());
    if let Some(idle) = &idle {
        editor.banner.set_title(&idle.note);
        editor.banner.set_revealed(true);
        crate::processing_ui::describe(editor.banner.upcast_ref(), &idle.note);
    }
    let mut rows = step_list_view::rows(ui, &editor.id, None, shown);
    if rows.is_empty() {
        let none = adw::ActionRow::builder()
            .title(gettextrs::gettext("None"))
            .build();
        rows.push(none.upcast());
    }
    for row in rows {
        editor.steps.add(&row);
        editor.rows.borrow_mut().push(row);
    }
    editor.adding.fill(ui, &graph, &world);

    fill_parts(ui, editor, &graph);

    if let Some(widget) = focused.and_then(|name| find_named(editor.page.upcast_ref(), &name)) {
        widget.grab_focus();
    }
}

/// The menu open on one of `editor`'s rows. A refresh would take the row out
/// and the menu with it, from under the person choosing: the models change by
/// themselves some seconds after one is picked.
fn open_menu(editor: &Editor) -> Option<gtk::Popover> {
    let opened = |button: &gtk::MenuButton| button.popover().filter(WidgetExt::is_visible);
    editor.shown.borrow().iter().find_map(|(_, row)| {
        find(row.upcast_ref(), &|w| {
            w.downcast_ref().and_then(opened).is_some()
        })
        .and_downcast_ref()
        .and_then(opened)
    })
}

/// The name of the part of the page `widget` is in or is, if it has one.
fn named_part(widget: &gtk::Widget) -> Option<String> {
    let mut at = Some(widget.clone());
    while let Some(w) = at {
        let name = w.widget_name();
        if [
            "graph-name",
            "setup-on",
            "trigger",
            "choose-file",
            "step-",
            "input",
            "model",
            "output-",
            "add-output",
            "speaker-labels",
            "runs-on",
        ]
        .iter()
        .any(|p| name.starts_with(p))
        {
            return Some(name.to_string());
        }
        at = w.parent();
    }
    None
}

/// A chip as a flat menu button showing its value, centred in its row,
/// like the Change button of an output.
fn plain(chip: &gtk::MenuButton) {
    chip.remove_css_class("chip");
    chip.add_css_class("flat");
    chip.set_valign(gtk::Align::Center);
}

/// A row of a part: `title` over a dimmed `note`, and `control` at its
/// end, which a press anywhere on the row operates.
fn part_row(title: &str, note: Option<&str>, control: &impl IsA<gtk::Widget>) -> adw::ActionRow {
    part_row_ends(title, note, &[control.as_ref().clone()])
}

/// Manage trailing controls together so their order survives responsive layout.
fn part_row_ends(title: &str, note: Option<&str>, ends: &[gtk::Widget]) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .title_lines(0)
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    if let Some(note) = note {
        row.set_subtitle(note);
    }
    // A title alone with one control fits beside it at a normal text size:
    // the title wraps. Stacking would leave the control on a line of its own.
    // Large text leaves the title no room beside it.
    match ends {
        [only] if note.is_none() && !step_list_view::large_text() => row.add_suffix(only),
        _ => crate::ui::narrow::stack_when_narrow(&row, ends, |_| {}),
    }
    row.set_activatable_widget(ends.first());
    // libadwaita labels that control with the row's title, which hides its
    // own name: "Model", and not which one.
    if let Some(first) = ends.first() {
        first.reset_relation(gtk::AccessibleRelation::LabelledBy);
    }
    row
}

/// "Runs on", what the choice costs and, when it will not fit, the warning:
/// only for a model that offers more than one engine.
fn runs_on_rows(
    ui: &Rc<ProcessingUi>,
    graph: &Graph,
    snap: Option<&str>,
    model: &str,
) -> Vec<adw::PreferencesRow> {
    let all = ui.engines.borrow();
    let Some(engines) = engine_row::offered(&all, snap) else {
        return Vec::new();
    };
    let chosen = graph
        .model
        .engine
        .as_deref()
        .filter(|c| engines.engines().iter().any(|e| e == c));
    let label = chosen.map_or_else(
        || gettextrs::gettext("Same as everyone"),
        engine_row::engine_label,
    );
    let popover = gtk::Popover::new();
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 6);
    choices.set_margin_top(6);
    choices.set_margin_bottom(6);
    choices.set_margin_start(6);
    choices.set_margin_end(6);
    let mut group: Option<gtk::CheckButton> = None;
    let options = std::iter::once((None, gettextrs::gettext("Same as everyone"))).chain(
        engines
            .engines()
            .into_iter()
            .map(|e| (Some(e.clone()), engine_row::engine_label(&e))),
    );
    for (value, text) in options {
        let radio = gtk::CheckButton::builder()
            .label(&text)
            .active(value.as_deref() == chosen)
            .build();
        radio.set_group(group.as_ref());
        group.get_or_insert_with(|| radio.clone());
        radio.connect_toggled({
            let (ui, id, popover) = (Rc::downgrade(ui), graph.id.clone(), popover.clone());
            move |radio| {
                let Some(ui) = ui.upgrade().filter(|_| radio.is_active()) else {
                    return;
                };
                popover.popdown();
                graphs_ui::change(&ui, &id, |g| g.model.engine.clone_from(&value));
            }
        });
        choices.append(&radio);
    }
    popover.set_child(Some(&choices));
    // Wraps at a few letters, so at large text "Same as everyone" leaves the
    // title its room instead of squeezing it to a letter a line.
    let words = gtk::Label::builder()
        .label(&label)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(10)
        .justify(gtk::Justification::Right)
        .build();
    let button = gtk::MenuButton::builder()
        .child(&words)
        .always_show_arrow(true)
        .popover(&popover)
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .build();
    button.set_widget_name("runs-on");
    // TRANSLATORS: the Runs on button read aloud; {choice} is Same as everyone, CPU or GPU.
    let frame = gettextrs::gettext("Runs on {choice}, choose where this setup runs the model");
    graphs_ui::name_menu(&button, &frame.replace("{choice}", &label));
    let mut rows = vec![part_row(&gettextrs::gettext("Runs on"), None, &button).upcast()];

    let Some(engine) = engines.effective(chosen) else {
        return rows;
    };
    let graphs = ui.processing().graphs.clone();
    let models = ui.models.borrow().clone();
    let snap_of = |g: &Graph| graphs_ui::model_snap(ui, g, &models);
    let sharers = engine_row::sharers(&graphs, graph, &snap_of, engines);
    let line = engine_row::memory_line(model, &engine, engines.cost(&engine), &sharers);
    let memory = adw::ActionRow::builder()
        .title(gettextrs::gettext("Memory"))
        .subtitle(&line)
        .title_lines(0)
        .subtitle_lines(0)
        .use_markup(false)
        .build();
    rows.push(memory.upcast());
    if let Some(warning) = engine_row::warning(engines.short_of(&engine), engines) {
        let row = adw::ActionRow::builder()
            .title(&warning)
            .title_lines(0)
            .use_markup(false)
            .css_classes(["error"])
            .build();
        row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        rows.push(row.upcast());
    }
    rows
}

/// Input, speech model and outputs, as stored.
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
fn fill_parts(ui: &Rc<ProcessingUi>, editor: &Editor, graph: &Graph) {
    let mut shown = editor.shown.borrow_mut();
    let mut put = |group: &adw::PreferencesGroup, row: adw::PreferencesRow| {
        group.add(&row);
        shown.push((group.clone(), row));
    };

    let processing = ui.processing();
    let on = processing.active().is_some_and(|g| g.id == graph.id);
    let switch = match graph.kind {
        Kind::Dictation if graphs_view::own_keys(graph).is_none() => {
            let switch = graphs_ui::dictation_switch(ui, graph, &graphs_view::name(graph), on);
            // The existing handover uses the shipped default. If it cannot
            // take over, the current setup must stay on.
            let mut after = processing.clone();
            switch.set_sensitive(!on || after.deactivate(&graph.id));
            Some((gettextrs::gettext("In use"), switch))
        }
        Kind::Captions => Some((
            gettextrs::gettext("On"),
            crate::captions_live::switch(ui, graph, &graphs_view::name(graph)),
        )),
        Kind::Dictation | Kind::File => None,
    };
    if let Some((title, switch)) = switch {
        switch.set_widget_name("setup-on");
        put(&editor.named, part_row(&title, None, &switch).upcast());
    }
    if graph.kind == Kind::Dictation {
        let chip = graphs_ui::trigger_chip_with(ui, graph);
        chip.set_widget_name("trigger");
        plain(&chip);
        put(
            &editor.input,
            part_row(&gettextrs::gettext("Started by"), None, &chip).upcast(),
        );
    }
    if graph.kind == Kind::File {
        let choose = graphs_ui::choose_file_button(&graph.id, &graphs_view::name(graph));
        choose.set_widget_name("choose-file");
        choose.remove_css_class("chip");
        choose.add_css_class("flat");
        choose.set_valign(gtk::Align::Center);
        let row = part_row(
            &gettextrs::gettext("The file you transcribe"),
            None,
            &choose,
        );
        put(&editor.input, row.upcast());
    } else {
        let chip = graphs_ui::source_chip_with(ui, graph, false);
        chip.set_widget_name("input");
        plain(&chip);
        let row = part_row(&gettextrs::gettext("Listen to"), None, &chip);
        put(&editor.input, row.upcast());
    }

    let models = ui.models.borrow().clone();
    let snap = graphs_ui::model_snap(ui, graph, &models);
    let name = graphs_ui::model_name(snap.as_deref());
    let chip = graphs_ui::model_chip_with(ui, graph, &name, false);
    chip.set_widget_name("model");
    plain(&chip);
    let row = part_row(&gettextrs::gettext("Model"), None, &chip);
    put(&editor.model, row.upcast());
    for row in runs_on_rows(ui, graph, snap.as_deref(), &name) {
        put(&editor.model, row);
    }
    if matches!(graph.kind, Kind::File | Kind::Captions) {
        let subtitle = if graph.kind == Kind::File {
            gettextrs::gettext("Start a new paragraph for each speaker (Speaker 1, Speaker 2, …)")
        } else {
            gettextrs::gettext("Show a Speaker N chip at the start of each speaker's line")
        };
        let speakers = adw::SwitchRow::builder()
            .title(gettextrs::gettext("Label speakers"))
            .subtitle(&subtitle)
            .active(graph.speaker_labels)
            .use_markup(false)
            .build();
        speakers.set_widget_name("speaker-labels");
        let ui_ref = Rc::clone(ui);
        let id = graph.id.clone();
        speakers.connect_active_notify(move |row| {
            let active = row.is_active();
            graphs_ui::change(&ui_ref, &id, |g| g.speaker_labels = active);
        });
        put(&editor.model, speakers.upcast());
        if let Some(row) = crate::diarization_row::row(ui) {
            put(&editor.model, row.upcast());
        }
    }

    for (index, output) in graph.outputs.iter().enumerate() {
        if !graphs_view::shows_output(graph, &output.sink) {
            continue;
        }
        let said = graphs_view::sink_short(&output.sink);
        let popover = gtk::Popover::new();
        popover.set_child(Some(&graphs_ui::sink_menu(
            ui,
            graph,
            Some(index),
            &popover,
        )));
        let change = gtk::MenuButton::builder()
            .label(gettextrs::gettext("Change"))
            .valign(gtk::Align::Center)
            .popover(&popover)
            .css_classes(["flat"])
            .build();
        change.set_widget_name(&format!("output-{index}"));
        // TRANSLATORS: the Change button of an output, read aloud; {output} is where text goes.
        let frame = gettextrs::gettext("Change {output}");
        graphs_ui::name_menu(&change, &frame.replace("{output}", &said));
        let mut ends = vec![change.clone().upcast()];
        if graph.kind == Kind::File
            || graph
                .outputs
                .iter()
                .filter(|o| graphs_view::shows_output(graph, &o.sink))
                .count()
                > 1
        {
            let remove = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                .build();
            // TRANSLATORS: removes an output; {output} is where text goes.
            let frame = gettextrs::gettext("Remove {output}");
            name_button(&remove, &frame.replace("{output}", &said));
            remove.set_widget_name(&format!("output-{index}-remove"));
            remove.connect_clicked({
                let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
                move |_| {
                    if let Some(ui) = ui.upgrade() {
                        graphs_ui::change(&ui, &id, |g| {
                            if index < g.outputs.len() {
                                g.outputs.remove(index);
                            }
                        });
                    }
                }
            });
            ends.push(remove.upcast());
        }
        let (title, place) = graphs_view::sink_row(&output.sink);
        let row = part_row_ends(&title, place.as_deref(), &ends);
        // A path has no words to keep whole.
        crate::ui::narrow::set_verbatim(&row, place.is_some());
        put(&editor.outputs, row.upcast());
        if output.sink == Sink::Speak {
            let world = ui.world();
            let spoken = graph_edit::spoken_steps(graph, &ui.dictated(), &world);
            for row in step_list_view::rows(ui, &editor.id, Some(index), spoken) {
                put(&editor.outputs, row);
            }
            if let Some(row) = crate::voice_row::row(ui, graph) {
                put(&editor.outputs, row);
            }
        }
    }
    if let Some(note) = graphs_view::hidden_outputs_note(graph) {
        let row = adw::ActionRow::builder()
            .title(note)
            .title_lines(0)
            .use_markup(false)
            .build();
        row.set_widget_name("hidden-outputs-note");
        put(&editor.outputs, row.upcast());
    }
    if graphs_view::saves_text_file(graph) {
        let row = adw::ActionRow::builder()
            .title(graphs_view::text_file_output())
            .subtitle(graphs_view::text_file_note())
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        put(&editor.outputs, row.upcast());
    }
    if graphs_view::can_add_output(graph)
        || (graph.kind == Kind::Captions && graphs_view::sink_free(graph, None, &Sink::Captions))
    {
        let popover = gtk::Popover::new();
        popover.set_child(Some(&graphs_ui::sink_menu(ui, graph, None, &popover)));
        let add = gtk::MenuButton::builder()
            .icon_name("list-add-symbolic")
            .valign(gtk::Align::Center)
            .popover(&popover)
            .css_classes(["flat"])
            .build();
        add.set_widget_name("add-output");
        graphs_ui::name_menu(&add, &gettextrs::gettext("Add Output"));
        let row = part_row(&gettextrs::gettext("Add Output"), None, &add);
        put(&editor.outputs, row.upcast());
    }
}

pub(crate) fn find_named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    find(root, &|w| w.widget_name() == name)
}

pub(crate) fn find(
    root: &gtk::Widget,
    wanted: &dyn Fn(&gtk::Widget) -> bool,
) -> Option<gtk::Widget> {
    let mut child = root.first_child();
    while let Some(widget) = child {
        if wanted(&widget) {
            return Some(widget);
        }
        if let Some(found) = find(&widget, wanted) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::processing_ui::tests::{
        NARROW, NarrowWindow, all, installed, pump, settle, type_keys,
    };
    use myna_graphs::graphs::Graphs;

    pub(crate) fn open_new(kind: Kind) -> (Rc<ProcessingUi>, gtk::Widget) {
        let (ui, _page) = installed(&Graphs::shipped());
        ui.add_graph(kind);
        let page = ui.editor().unwrap().page.clone();
        (ui, page.upcast())
    }

    fn texts(root: &gtk::Widget) -> Vec<String> {
        let mut widgets = Vec::new();
        all(root, &mut widgets);
        widgets
            .iter()
            .filter_map(|w| {
                w.downcast_ref::<gtk::Label>()
                    .map(|l| l.label().to_string())
            })
            .collect()
    }

    fn position(shown: &[String], text: &str) -> usize {
        shown
            .iter()
            .position(|t| t == text)
            .unwrap_or_else(|| panic!("{text} in {shown:?}"))
    }

    /// A page, and the widget to measure: the page itself, or a menu's
    /// content, which its button has to hold.
    pub(crate) type Built = (Rc<ProcessingUi>, gtk::Widget, gtk::Widget);
    type Build = Box<dyn Fn() -> Built>;

    pub(crate) fn whole(kind: Kind, build: fn(Kind) -> (Rc<ProcessingUi>, gtk::Widget)) -> Built {
        let (ui, page) = build(kind);
        (ui, page.clone(), page)
    }

    /// A setup's page, which the navigation view that pushed it holds.
    pub(crate) fn pushed(kind: Kind) -> Built {
        let (ui, page) = open_new(kind);
        let nav = ui.nav().upcast();
        (ui, nav, page)
    }

    pub(crate) fn tab(kind: Kind) -> (Rc<ProcessingUi>, gtk::Widget) {
        let (ui, _page) = installed(&Graphs::shipped());
        let nav = adw::NavigationView::new();
        crate::kind_tabs::install(&ui, &nav, kind);
        (ui, nav.upcast())
    }

    pub(crate) fn setups(_: Kind) -> (Rc<ProcessingUi>, gtk::Widget) {
        let (ui, page) = installed(&Graphs::shipped());
        (ui, page.upcast())
    }

    fn menu(kind: Kind) -> Built {
        let (ui, _page) = installed(&Graphs::shipped());
        let button = crate::add_setup_ui::button(&ui, kind);
        let content = button.popover().unwrap().child().unwrap();
        (ui, button.upcast(), content)
    }

    fn modified() -> Built {
        let (ui, _) = installed(&Graphs::shipped());
        graphs_ui::change(&ui, "clean-and-tidy", |g| g.steps[0].on = false);
        open(&ui, "clean-and-tidy");
        let page = ui.editor().unwrap().page.clone().upcast();
        (Rc::clone(&ui), ui.nav().upcast(), page)
    }

    /// Every page a person can open, shown in a 360 px window at 200%
    /// text: none may need more.
    #[test]
    fn every_page_fits_a_narrow_window_at_large_text() {
        crate::ui::on_gtk_thread(|| {
            let pages: Vec<(&str, Build)> = vec![
                ("Dictation tab", Box::new(|| whole(Kind::Dictation, setups))),
                ("Captions tab", Box::new(|| whole(Kind::Captions, tab))),
                ("Transcribe tab", Box::new(|| whole(Kind::File, tab))),
                ("Dictation setup", Box::new(|| pushed(Kind::Dictation))),
                ("Modified ready-made setup", Box::new(modified)),
                ("Captions setup", Box::new(|| pushed(Kind::Captions))),
                ("Transcribe setup", Box::new(|| pushed(Kind::File))),
                (
                    "Dictation Add Setup menu",
                    Box::new(|| menu(Kind::Dictation)),
                ),
                ("Captions Add Setup menu", Box::new(|| menu(Kind::Captions))),
                ("Transcribe Add Setup menu", Box::new(|| menu(Kind::File))),
            ];
            let mut over = Vec::new();
            for (name, build) in &pages {
                // A window that has held a wider page stays that wide.
                let window = NarrowWindow::large_text();
                let (_ui, place, measured) = build();
                let (min, wide) = window.needs(&place, &measured);
                if min > NARROW {
                    over.push(format!("{name} needs {min} px: {wide:#?}"));
                }
            }
            assert!(over.is_empty(), "wider than {NARROW} px: {over:#?}");
        });
    }

    #[test]
    fn the_pages_input_and_model_are_flat_buttons_whose_words_stay_whole() {
        crate::ui::on_gtk_thread(|| {
            for kind in [Kind::Dictation, Kind::Captions] {
                let (_ui, page) = open_new(kind);
                for name in ["input", "model"] {
                    let chip = find_named(&page, name)
                        .and_downcast::<gtk::MenuButton>()
                        .unwrap_or_else(|| panic!("{kind:?} {name}"));
                    assert!(chip.has_css_class("flat"), "{kind:?} {name}");
                    assert!(!chip.has_css_class("chip"), "{kind:?} {name}");
                    assert_eq!(chip.valign(), gtk::Align::Center, "{kind:?} {name}");
                    let mut inside = Vec::new();
                    all(chip.upcast_ref(), &mut inside);
                    let words = inside
                        .iter()
                        .find_map(|w| w.downcast_ref::<gtk::Label>())
                        .expect("the chip's words");
                    assert!(!words.wraps(), "{kind:?} {name} breaks its words");
                }
            }
        });
    }

    /// A row's title would hide what its control says of the choice made.
    #[test]
    fn every_control_of_a_row_keeps_its_own_name() {
        crate::ui::on_gtk_thread(|| {
            for (kind, names) in [
                (
                    Kind::Dictation,
                    &[
                        "setup-on", "trigger", "input", "model", "output-0", "add-step",
                    ][..],
                ),
                (
                    Kind::Captions,
                    &["setup-on", "input", "model", "add-step"][..],
                ),
                (Kind::File, &["choose-file", "model", "add-step"][..]),
            ] {
                let (_ui, page) = open_new(kind);
                for name in names {
                    let control =
                        find_named(&page, name).unwrap_or_else(|| panic!("{kind:?} has no {name}"));
                    assert!(
                        gtk::test_accessible_has_property(&control, gtk::AccessibleProperty::Label),
                        "{kind:?} {name} has no name of its own"
                    );
                    assert!(
                        !gtk::test_accessible_has_relation(
                            &control,
                            gtk::AccessibleRelation::LabelledBy
                        ),
                        "{kind:?} {name} is named by its row"
                    );
                }
            }
        });
    }

    #[test]
    fn opening_a_page_leaves_the_name_unselected() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Dictation);
            let window = gtk::Window::builder()
                .child(&ui.nav())
                .default_width(NARROW)
                .build();
            window.present();
            settle();
            let mut widgets = Vec::new();
            all(&page, &mut widgets);
            let name = widgets
                .iter()
                .find_map(|w| w.downcast_ref::<adw::EntryRow>())
                .expect("the name");
            assert_eq!(name.selection_bounds().map(|(a, b)| b - a), None);
            window.destroy();
        });
    }

    /// A click in Name before the page has picked its first focus.
    #[test]
    fn a_caret_put_in_the_name_at_once_stays_there() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _) = installed(&Graphs::shipped());
            let window = gtk::Window::builder().child(&ui.nav()).build();
            window.present();
            settle();
            ui.add_graph(Kind::Dictation);
            let page = ui.editor().unwrap().page.clone();
            let name = find_named(page.upcast_ref(), "graph-name").expect("Name");
            let mut inside = Vec::new();
            all(&name, &mut inside);
            let text = inside
                .into_iter()
                .find_map(|w| w.downcast::<gtk::Text>().ok())
                .expect("its text");
            assert!(text.grab_focus_without_selecting());
            text.set_position(-1);
            settle();
            let focus = GtkWindowExt::focus(&window).expect("focus");
            assert!(focus.is_ancestor(&name), "focus went to {focus:?}");
            window.destroy();
        });
    }

    #[test]
    fn the_page_has_name_input_model_steps_outputs_then_delete_in_that_order() {
        crate::ui::on_gtk_thread(|| {
            for kind in [Kind::Dictation, Kind::Captions, Kind::File] {
                let (_ui, page) = open_new(kind);
                let shown = texts(&page);
                let order = [
                    "1. Input",
                    "2. Speech model",
                    "3. Steps (optional)",
                    "4. Outputs",
                    "Delete Setup",
                ]
                .map(|t| position(&shown, t));
                assert!(order.windows(2).all(|w| w[0] < w[1]), "{kind:?} {shown:?}");
            }
        });
    }

    #[test]
    fn each_kind_has_its_own_start_controls() {
        crate::ui::on_gtk_thread(|| {
            for kind in [Kind::Dictation, Kind::Captions, Kind::File] {
                let (_ui, page) = open_new(kind);
                let shown = texts(&page);
                assert_eq!(
                    shown.contains(&"Started by".to_owned()),
                    kind == Kind::Dictation
                );
                assert_eq!(find_named(&page, "setup-on").is_some(), kind != Kind::File);
                assert_eq!(
                    find_named(&page, "choose-file").is_some(),
                    kind == Kind::File
                );
                if kind == Kind::Dictation {
                    let trigger = find_named(&page, "trigger")
                        .and_downcast::<gtk::MenuButton>()
                        .unwrap();
                    assert!(
                        texts(&trigger.child().unwrap()).contains(&"Dictation Shortcut".to_owned())
                    );
                }
                if kind != Kind::File {
                    let title = if kind == Kind::Dictation {
                        "In use"
                    } else {
                        "On"
                    };
                    assert!(position(&shown, "Name") < position(&shown, title));
                    assert!(position(&shown, title) < position(&shown, "1. Input"));
                }
            }
        });
    }

    #[test]
    fn the_editor_switch_uses_the_existing_dictation_handover() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Dictation);
            let id = ui.editor().unwrap().id.clone();
            let switch = || {
                find_named(&page, "setup-on")
                    .and_downcast::<gtk::Switch>()
                    .unwrap()
            };
            switch().set_active(true);
            assert_eq!(ui.processing().active().unwrap().id, id);
            switch().set_active(false);
            assert_eq!(
                ui.processing().active().unwrap().id,
                myna_graphs::graphs::DEFAULT_PRESET
            );
            graphs_ui::change(&ui, &id, |g| {
                g.trigger = Some(myna_graphs::graphs::Trigger::Shortcut {
                    keys: Some("<Control>F8".into()),
                });
            });
            assert!(find_named(&page, "setup-on").is_none());
            assert!(texts(&page).contains(&crate::shortcut_ui::key_label("<Control>F8")));
        });
    }

    #[test]
    fn the_captions_editor_switch_starts_and_stops_only_its_setup() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            let switch = || {
                find_named(&page, "setup-on")
                    .and_downcast::<gtk::Switch>()
                    .unwrap()
            };
            switch().set_active(true);
            assert!(crate::captions_live::enabled(&ui.settings).contains(&id));
            switch().set_active(false);
            assert!(!crate::captions_live::enabled(&ui.settings).contains(&id));
        });
    }

    #[test]
    fn the_last_dictation_setup_is_locked_on() {
        crate::ui::on_gtk_thread(|| {
            let mut graphs = Graphs::shipped();
            graphs
                .graphs
                .retain(|g| g.id == myna_graphs::graphs::DEFAULT_PRESET);
            graphs.activate(Some(myna_graphs::graphs::DEFAULT_PRESET));
            let (ui, _) = installed(&graphs);
            open(&ui, myna_graphs::graphs::DEFAULT_PRESET);
            let page = ui.editor().unwrap().page.clone();
            let switch = find_named(page.upcast_ref(), "setup-on")
                .and_downcast::<gtk::Switch>()
                .unwrap();
            assert!(switch.is_active());
            assert!(!switch.is_sensitive());
        });
    }

    #[test]
    fn a_modified_ready_made_setup_can_be_reset_in_the_editor() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _) = installed(&Graphs::shipped());
            open(&ui, "clean-and-tidy");
            let page = ui.editor().unwrap().page.clone();
            assert!(!ui.editor().unwrap().resetting.is_visible());
            graphs_ui::change(&ui, "clean-and-tidy", |g| {
                g.name = "My tidy setup".into();
                g.steps[0].on = false;
            });
            assert!(ui.editor().unwrap().resetting.is_visible());
            let reset = find_named(page.upcast_ref(), "reset-setup")
                .and_downcast::<gtk::Button>()
                .expect("reset");
            let window = gtk::Window::builder()
                .child(&ui.nav())
                .default_width(900)
                .build();
            window.present();
            settle();
            assert!(reset.grab_focus());
            reset.emit_clicked();
            settle();
            let focus = GtkWindowExt::focus(&window).expect("reset must leave focus on the page");
            let name_widget = find_named(page.upcast_ref(), "graph-name").unwrap();
            assert!(focus == name_widget || focus.is_ancestor(&name_widget));
            window.destroy();
            assert!(!ui.processing().graph("clean-and-tidy").unwrap().modified());
            assert!(!ui.editor().unwrap().resetting.is_visible());
            let name = find_named(page.upcast_ref(), "graph-name")
                .and_downcast::<adw::EntryRow>()
                .unwrap();
            assert_eq!(
                name.text(),
                ui.processing().graph("clean-and-tidy").unwrap().name
            );
            let (custom, _) = open_new(Kind::Dictation);
            assert!(!custom.editor().unwrap().resetting.is_visible());
        });
    }

    #[test]
    fn a_captions_page_shows_what_it_listens_to_and_where_it_writes() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page) = open_new(Kind::Captions);
            let shown = texts(&page);
            assert!(shown.contains(&"Listen to".to_owned()), "{shown:?}");
            assert!(
                shown.contains(&"Captions on screen".to_owned()),
                "{shown:?}"
            );
            assert!(shown.contains(&"None".to_owned()), "no steps: {shown:?}");
        });
    }

    #[test]
    fn output_controls_keep_change_before_remove_in_a_wide_window() {
        crate::ui::on_gtk_thread(|| {
            // Use an explicit normal text scale. Earlier large-text tests
            // restore the Xft sentinel (-1), which GTK 4.14's AdwClamp can
            // interpret as a tiny scale rather than the desktop default.
            let settings = gtk::Settings::default().unwrap();
            let dpi = settings.gtk_xft_dpi();
            settings.set_gtk_xft_dpi(96 * 1024);
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            graphs_ui::change(&ui, &id, |g| {
                g.outputs.push(myna_graphs::graphs::Output {
                    sink: Sink::Speak,
                    steps: Vec::new(),
                });
            });
            let window = gtk::Window::builder()
                .child(&ui.nav())
                .default_width(900)
                .default_height(700)
                .build();
            window.present();
            let change = find_named(&page, "output-0").unwrap();
            // Bring Outputs into the viewport: GTK 4.14 leaves offscreen
            // rows at their provisional allocation, even after a paint.
            assert!(change.grab_focus());
            crate::processing_ui::tests::settle_layout(&window);
            let remove = find_named(&page, "output-0-remove").unwrap();
            let row = change.ancestor(adw::ActionRow::static_type()).unwrap();
            assert!(
                row.width() >= crate::ui::narrow::NARROW_ROW,
                "row width {}",
                row.width()
            );
            assert_eq!(change.parent(), remove.parent());
            assert_eq!(change.next_sibling(), Some(remove));
            window.destroy();
            settings.set_gtk_xft_dpi(dpi);
        });
    }

    #[test]
    fn captions_on_screen_can_be_removed_when_reading_aloud_stays() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            graphs_ui::change(&ui, &id, |g| {
                g.outputs.push(myna_graphs::graphs::Output {
                    sink: Sink::Speak,
                    steps: Vec::new(),
                });
            });
            refresh(&ui);
            let remove = |page: &gtk::Widget, index: usize| {
                find_named(page, &format!("output-{index}-remove"))
            };
            let button = remove(&page, 0).expect("a remove button");
            button.downcast::<gtk::Button>().unwrap().emit_clicked();
            let sinks: Vec<Sink> = ui
                .processing()
                .graph(&id)
                .unwrap()
                .outputs
                .iter()
                .map(|o| o.sink.clone())
                .collect();
            assert_eq!(sinks, [Sink::Speak]);
            refresh(&ui);
            assert!(remove(&page, 0).is_none(), "the last output stays");
        });
    }

    #[test]
    fn the_only_output_a_captions_setup_shows_cannot_be_removed() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            graphs_ui::change(&ui, &id, |g| {
                g.outputs.push(myna_graphs::graphs::Output {
                    sink: Sink::Type,
                    steps: Vec::new(),
                });
            });
            refresh(&ui);
            assert!(
                find_named(&page, "output-0-remove").is_none(),
                "typing is not a captions output, so captions on screen is the last"
            );
        });
    }

    #[test]
    fn a_file_page_says_its_input_is_the_file_and_offers_no_source() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page) = open_new(Kind::File);
            let shown = texts(&page);
            assert!(
                shown.contains(&"The file you transcribe".to_owned()),
                "{shown:?}"
            );
            assert!(!shown.contains(&"Listen to".to_owned()));
            assert!(find_named(&page, "input").is_none());
        });
    }

    #[test]
    fn a_file_page_shows_the_text_file_only_when_that_is_where_it_saves() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::File);
            let shown = texts(&page);
            assert!(
                shown.contains(&"Save to a text file".to_owned()),
                "{shown:?}"
            );
            let id = ui.editor().unwrap().id.clone();
            let mut processing = ui.processing();
            processing.graph_mut(&id).unwrap().outputs = vec![
                myna_graphs::graphs::Output::default(),
                myna_graphs::graphs::Output {
                    sink: Sink::Clipboard,
                    steps: Vec::new(),
                },
            ];
            ui.write(&processing);
            let shown = texts(&page);
            assert!(
                shown.contains(&"Copy to the clipboard".to_owned()),
                "{shown:?}"
            );
            assert!(
                !shown.contains(&"Save to a text file".to_owned()),
                "{shown:?}"
            );
            assert!(
                !shown.contains(&"Type into the app".to_owned()),
                "{shown:?}"
            );
        });
    }

    #[test]
    fn the_page_follows_the_store_for_outputs_and_the_name() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            let mut processing = ui.processing();
            processing
                .graph_mut(&id)
                .unwrap()
                .outputs
                .push(myna_graphs::graphs::Output {
                    sink: Sink::File {
                        path: "/tmp/notes.md".into(),
                        grant: None,
                    },
                    steps: Vec::new(),
                });
            ui.write(&processing);
            let mut widgets = Vec::new();
            all(&page, &mut widgets);
            let rows: Vec<(String, String)> = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::ActionRow>())
                .map(|r| (r.title().into(), r.subtitle().unwrap_or_default().into()))
                .collect();
            assert!(
                rows.contains(&("Save to a file".into(), "/tmp/notes.md".into())),
                "{rows:?}"
            );
            let titles: Vec<&str> = rows.iter().map(|(title, _)| title.as_str()).collect();
            assert_eq!(
                titles
                    .iter()
                    .filter(|t| **t == "Captions on screen")
                    .count(),
                1,
                "{titles:?}"
            );
        });
    }

    #[test]
    fn a_setup_that_reads_aloud_offers_the_installed_voices() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Dictation);
            let id = ui.editor().unwrap().id.clone();
            assert!(find_named(&page, "voice").is_none(), "nothing is read");
            *ui.voices.borrow_mut() = crate::voice_row::parse(Some(
                r#"[{"id":"en_US-norman-medium","language":"en-US","name":"Norman"}]"#,
            ));
            graphs_ui::change(&ui, &id, |g| {
                g.outputs.push(myna_graphs::graphs::Output {
                    sink: Sink::Speak,
                    steps: Vec::new(),
                });
            });
            refresh(&ui);
            let row = find_named(&page, "voice")
                .and_then(|w| w.downcast::<adw::ComboRow>().ok())
                .expect("a voice row");
            row.set_selected(1);
            let stored = ui.processing().graph(&id).unwrap().voice.clone();
            assert_eq!(stored.as_deref(), Some("en_US-norman-medium"));
        });
    }

    #[test]
    fn a_captions_setup_that_reads_aloud_offers_the_voices_too() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            *ui.voices.borrow_mut() = crate::voice_row::parse(Some(
                r#"[{"id":"es_ES-davefx-medium","language":"es-ES","name":"Davefx"}]"#,
            ));
            graphs_ui::change(&ui, &id, |g| {
                g.language = "es".into();
                g.outputs.push(myna_graphs::graphs::Output {
                    sink: Sink::Speak,
                    steps: Vec::new(),
                });
            });
            refresh(&ui);
            let row = find_named(&page, "voice")
                .and_then(|w| w.downcast::<adw::ComboRow>().ok())
                .expect("a voice row");
            row.set_selected(1);
            let stored = ui.processing().graph(&id).unwrap().voice.clone();
            assert_eq!(stored.as_deref(), Some("es_ES-davefx-medium"));
        });
    }

    #[test]
    fn the_voice_stays_under_read_aloud_whatever_output_comes_after() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let id = ui.editor().unwrap().id.clone();
            *ui.voices.borrow_mut() = crate::voice_row::parse(Some(
                r#"[{"id":"en_US-norman-medium","language":"en-US","name":"Norman"}]"#,
            ));
            graphs_ui::change(&ui, &id, |g| {
                g.outputs = [Sink::Speak, Sink::Captions]
                    .map(|sink| myna_graphs::graphs::Output {
                        sink,
                        steps: Vec::new(),
                    })
                    .into();
            });
            refresh(&ui);
            let mut widgets = Vec::new();
            all(&page, &mut widgets);
            let titles: Vec<String> = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::PreferencesRow>())
                .map(|row| row.title().to_string())
                .skip_while(|title| title != "Read aloud")
                .take(4)
                .collect();
            assert_eq!(
                titles,
                ["Read aloud", "Voice", "Captions on screen", "Add Output"]
            );
        });
    }

    #[test]
    fn the_read_aloud_output_shows_its_steps_and_the_voices_follow_them() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Dictation);
            let id = ui.editor().unwrap().id.clone();
            *ui.voices.borrow_mut() = crate::voice_row::parse(Some(
                r#"[{"id":"en_US-norman-medium","language":"en-US","name":"Norman"}]"#,
            ));
            let outputs = myna_graphs::graphs::presets().remove(3).outputs;
            graphs_ui::change(&ui, &id, |g| g.outputs = outputs);
            refresh(&ui);
            let to = find_named(&page, "output-1-step-0-to")
                .and_then(|w| w.downcast::<adw::ComboRow>().ok())
                .expect("the read-aloud translate step");
            let said = to.selected_item().and_downcast::<gtk::StringObject>();
            assert_eq!(said.unwrap().string(), "Français");
            assert!(find_named(&page, "output-1-step-0-remove").is_none());
            let voice = find_named(&page, "voice").expect("a row");
            assert!(
                voice.downcast_ref::<adw::ComboRow>().is_none(),
                "no installed voice reads French: nothing to pick"
            );
            let off = find_named(&page, "output-1-step-0-on")
                .and_then(|w| w.downcast::<gtk::Switch>().ok())
                .expect("its switch");
            // Not installed: it shows off and cannot be switched, the choice
            // stays stored.
            assert!(!off.is_active() && !off.is_sensitive());
            assert!(ui.processing().graph(&id).unwrap().outputs[1].steps[0].on);
            graphs_ui::change(&ui, &id, |g| g.outputs[1].steps[0].on = false);
            refresh(&ui);
            let stored = ui.processing().graph(&id).unwrap().outputs[1].steps[0].on;
            assert!(!stored);
            let voice = find_named(&page, "voice")
                .and_then(|w| w.downcast::<adw::ComboRow>().ok())
                .expect("English is read: Norman is offered");
            assert_eq!(voice.model().unwrap().n_items(), 2);
        });
    }

    #[test]
    fn opening_and_renaming_keeps_parts_populated_and_focus_in_name() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::File);
            let win = gtk::Window::builder().child(&ui.nav()).build();
            win.present();
            settle();

            // Page parts must be populated on open (not blank).
            let shown = texts(&page);
            assert!(
                shown.contains(&"The file you transcribe".to_owned()),
                "page was blank on open: {shown:?}"
            );
            assert!(find_named(&page, "speaker-labels").is_some());

            // Focus Name EntryRow, type characters, and verify focus stays inside Name.
            let name_widget = find_named(&page, "graph-name").expect("graph-name");
            let entry = name_widget
                .downcast::<adw::EntryRow>()
                .expect("adw::EntryRow");
            assert!(entry.grab_focus());
            settle();
            entry.set_text("Meeting");
            settle();
            // Simulate the asynchronous GFileMonitor keyfile reload that fires
            // after `connect_changed` has already cleared `editor.renaming`.
            entry.set_position(7);
            refresh(&ui);
            settle();
            let focused = GtkWindowExt::focus(&win).and_then(|w| named_part(&w));
            assert_eq!(
                focused.as_deref(),
                Some("graph-name"),
                "focus jumped out of Name after async keyfile refresh"
            );
            assert_eq!(
                entry.selection_bounds(),
                None,
                "async refresh selected all text in Name"
            );
            let id = ui.editor().unwrap().id.clone();
            assert_eq!(ui.processing().graph(&id).unwrap().name, "Meeting");
            win.close();
        });
    }

    #[test]
    fn a_setup_left_open_on_another_tab_stays_and_follows_its_changes() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = installed(&Graphs::shipped());
            let home = ui.nav();
            home.add(&adw::NavigationPage::new(&page, "home"));
            let captions = adw::NavigationView::new();
            crate::kind_tabs::install(&ui, &captions, Kind::Captions);
            let tabs = adw::ViewStack::new();
            tabs.add(&home);
            tabs.add(&captions);
            let win = gtk::Window::builder().child(&tabs).build();
            win.present();
            settle();
            ui.add_graph(Kind::Dictation);
            let first = ui.editor().unwrap();
            tabs.set_visible_child(&captions);
            settle();
            ui.add_graph(Kind::Captions);
            settle();
            assert!(ui.pushed(&first.page));
            let step = myna_graphs::graphs::GraphStep::new("text.plain");
            edit(&Rc::downgrade(&ui), &first.id, Edit::Rename("Mail".into()));
            edit(&Rc::downgrade(&ui), &first.id, Edit::Add { at: 0, step });
            settle();
            assert_eq!(first.page.title(), "Mail");
            assert!(find_named(first.page.upcast_ref(), "step-0-on").is_some());
            win.destroy();
        });
    }

    #[test]
    fn the_step_button_is_announced_as_add_step() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Dictation);
            let win = gtk::Window::builder().child(&ui.nav()).build();
            win.present();
            settle();
            let add = find_named(&page, "add-step").expect("the Add Step button");
            assert!(gtk::test_accessible_has_property(
                &add,
                gtk::AccessibleProperty::Label
            ));
            assert!(!gtk::test_accessible_has_relation(
                &add,
                gtk::AccessibleRelation::LabelledBy
            ));
            win.destroy();
        });
    }

    #[test]
    fn a_captions_setup_storing_hidden_outputs_says_they_do_nothing() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            assert!(find_named(&page, "hidden-outputs-note").is_none());
            let id = ui.editor().unwrap().id.clone();
            graphs_ui::change(&ui, &id, |g| {
                g.outputs.push(myna_graphs::graphs::Output {
                    sink: Sink::Clipboard,
                    steps: vec![],
                });
            });
            settle();
            let page = ui.editor().unwrap().page.clone();
            assert!(find_named(page.upcast_ref(), "hidden-outputs-note").is_some());
        });
    }

    /// The models change by themselves some seconds after one is picked: that
    /// must not close the menu a person has opened since.
    #[test]
    fn a_refresh_waits_for_the_open_menu_to_close() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Dictation);
            let win = gtk::Window::builder().child(&ui.nav()).build();
            win.present();
            settle();
            let model = || {
                find_named(&page, "model")
                    .and_downcast::<gtk::MenuButton>()
                    .expect("the model")
            };
            let before = model();
            let menu = before.popover().expect("its menu");
            before.popup();
            settle();
            assert!(menu.is_visible(), "the menu opens");
            ui.set_models(vec!["myna-whisper".into()]);
            settle();
            assert!(menu.is_visible(), "the refresh closed the menu");
            assert_eq!(model(), before, "the row was replaced under its menu");
            menu.popdown();
            settle();
            assert_ne!(model(), before, "the refresh was never made");
            assert!(texts(&page).contains(&"Whisper".to_owned()));
            win.destroy();
        });
    }

    /// A switch that rebuilds the rows hands the focus back to itself: a
    /// keyboard or screen-reader user stays where they were.
    #[test]
    fn label_speakers_keeps_the_focus_when_it_rebuilds_the_page() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = open_new(Kind::Captions);
            let win = gtk::Window::builder().child(&ui.nav()).build();
            win.present();
            settle();
            let speakers = find_named(&page, "speaker-labels")
                .and_downcast::<adw::SwitchRow>()
                .expect("Label speakers");
            assert!(speakers.grab_focus());
            speakers.set_active(!speakers.is_active());
            refresh(&ui);
            settle();
            let focused = GtkWindowExt::focus(&win).and_then(|w| named_part(&w));
            assert_eq!(focused.as_deref(), Some("speaker-labels"));
            win.destroy();
        });
    }

    /// Both editors have parts of the same names: what has the focus in
    /// one says nothing about the other, which redraws and keeps its hands
    /// off the focus.
    #[test]
    fn typing_in_one_setup_s_name_still_redraws_the_other() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = installed(&Graphs::shipped());
            let home = ui.nav();
            home.add(&adw::NavigationPage::new(&page, "home"));
            let captions = adw::NavigationView::new();
            crate::kind_tabs::install(&ui, &captions, Kind::Captions);
            let tabs = adw::ViewStack::new();
            tabs.add(&home);
            tabs.add(&captions);
            let win = gtk::Window::builder().child(&tabs).build();
            win.present();
            settle();
            ui.add_graph(Kind::Dictation);
            let first = ui.editor().unwrap();
            tabs.set_visible_child(&captions);
            settle();
            ui.add_graph(Kind::Captions);
            let second = ui.editor().unwrap();
            settle();
            let name = find_named(second.page.upcast_ref(), "graph-name").expect("Name");
            assert!(name.grab_focus());
            let step = myna_graphs::graphs::GraphStep::new("text.plain");
            edit(&Rc::downgrade(&ui), &first.id, Edit::Add { at: 0, step });
            settle();
            assert!(find_named(first.page.upcast_ref(), "step-0-on").is_some());
            let focus = GtkWindowExt::focus(&win).expect("focus");
            assert!(focus.is_ancestor(&name), "focus went to {focus:?}");
            win.destroy();
        });
    }

    /// The real store is a keyfile, which reports each write a second time
    /// when its file monitor fires.
    #[test]
    fn a_name_typed_over_the_keyfile_store_is_kept_and_so_is_focus() {
        crate::ui::on_gtk_thread(|| {
            let file = std::env::temp_dir().join(format!("myna-name-{}", std::process::id()));
            drop(std::fs::remove_file(&file));
            let backend =
                gio::functions::keyfile_settings_backend_new(file.to_str().unwrap(), "/", None);
            let settings = crate::processing_ui::tests::store_over(&backend);
            myna_settings::graphs::write(&Graphs::shipped(), &settings).unwrap();
            let page = adw::PreferencesPage::new();
            let nav = adw::NavigationView::new();
            nav.add(&adw::NavigationPage::new(&page, "home"));
            let overlay = adw::ToastOverlay::new();
            overlay.set_child(Some(&nav));
            let ui = ProcessingUi::install(&nav, &page, &overlay, settings);
            let win = gtk::Window::builder()
                .child(&overlay)
                .default_width(800)
                .default_height(900)
                .build();
            win.present();
            ui.add_graph(Kind::Dictation);
            // Until the page has its first focus, however long that takes,
            // as a person sees it before clicking in Name.
            let start = std::time::Instant::now();
            while GtkWindowExt::focus(&win)
                .and_then(|w| named_part(&w))
                .is_none_or(|part| {
                    !["setup-on", "trigger", "input", "model"].contains(&part.as_str())
                })
            {
                assert!(
                    start.elapsed().as_secs() < 30,
                    "the page took no choice focus: {:?}",
                    GtkWindowExt::focus(&win).and_then(|w| named_part(&w))
                );
                pump(20);
            }
            let id = ui.editor().unwrap().id.clone();
            let editor = ui.editor().unwrap().page.clone();
            let entry = find_named(editor.upcast_ref(), "graph-name")
                .and_downcast::<adw::EntryRow>()
                .unwrap();
            assert!(entry.grab_focus());
            pump(100);
            // Select the old name, which the first key then replaces.
            GtkWindowExt::focus(&win)
                .and_downcast::<gtk::Text>()
                .expect("the caret in Name")
                .select_region(0, -1);
            type_keys(&win, "My mail");
            pump(500);
            assert_eq!(entry.text(), "My mail");
            assert_eq!(entry.position(), 7);
            assert_eq!(entry.selection_bounds(), None);
            let focus = GtkWindowExt::focus(&win).expect("caret in Name");
            assert!(focus.is_ancestor(&entry), "focus went to {focus:?}");
            assert_eq!(ui.processing().graph(&id).unwrap().name, "My mail");
            win.destroy();
            drop(std::fs::remove_file(&file));
        });
    }
}
