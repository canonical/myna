//! A chain's editor: its name, then its steps in order, each switchable,
//! movable and removable, a step with a target set to one in place, and
//! each saying what it reads and whether it runs (`chain_view`). Steps are
//! added on the Add Step page. Every change is written at once.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_core::chains::{ChainStep, Processing};

use crate::add_step_ui::AddStep;
use crate::chain_view::{self, Component, Line, State, World};
use crate::processing_ui::{Action, ProcessingUi};

/// The open editor: the chain it edits and the group its steps fill.
pub struct Editor {
    pub id: String,
    page: adw::NavigationPage,
    steps: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::PreferencesRow>>,
    /// The Add Step page, refilled with the steps.
    adding: Rc<AddStep>,
}

/// Push the editor of chain `id`.
pub fn open(ui: &Rc<ProcessingUi>, id: &str) {
    let Some(chain) = ui.processing().chain(id).cloned() else {
        return;
    };
    let name = adw::EntryRow::builder()
        .title(gettextrs::gettext("Name"))
        .text(&chain.name)
        .show_apply_button(true)
        .build();
    name.connect_apply({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |entry| {
            let name = entry.text().trim().to_owned();
            edit(&ui, &id, |processing| {
                let chain = processing.chains.iter_mut().find(|c| c.id == id);
                if let Some(chain) = chain.filter(|_| !name.is_empty()) {
                    chain.name = name.clone();
                }
            });
        }
    });
    let named = adw::PreferencesGroup::new();
    named.add(&name);

    let add = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text(gettextrs::gettext("Add Step"))
        .valign(gtk::Align::Center)
        .build();
    add.add_css_class("flat");
    add.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Add Step",
    ))]);
    let adding = AddStep::new(ui, id);
    add.connect_clicked({
        let (ui, adding) = (Rc::downgrade(ui), Rc::downgrade(&adding));
        move |_| {
            if let (Some(ui), Some(adding)) = (ui.upgrade(), adding.upgrade()) {
                adding.reset();
                ui.nav.push(&adding.page);
            }
        }
    });
    let steps = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Steps"))
        .description(gettextrs::gettext(
            "Each step works on what the one above it wrote.",
        ))
        .header_suffix(&add)
        .build();

    let delete = gtk::Button::builder()
        .label(gettextrs::gettext("Delete Chain"))
        .halign(gtk::Align::Center)
        .build();
    delete.add_css_class("destructive-action");
    delete.add_css_class("pill");
    delete.connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_| {
            let Some(ui) = ui.upgrade() else { return };
            let mut processing = ui.processing();
            processing.chains.retain(|chain| chain.id != id);
            if processing.active.as_deref() == Some(id.as_str()) {
                processing.active = None;
            }
            ui.nav.pop();
            ui.write(&processing);
        }
    });
    let deleting = adw::PreferencesGroup::new();
    deleting.add(&delete);

    let content = adw::PreferencesPage::new();
    content.add(&named);
    content.add(&steps);
    content.add(&deleting);
    let page = crate::processing_ui::subpage(&chain.name, &content);
    // Hidden by a page pushed over it too; only gone once off the stack.
    page.connect_hidden({
        let ui = Rc::downgrade(ui);
        move |page| {
            let Some(ui) = ui.upgrade() else { return };
            let stack = ui.nav.navigation_stack();
            if (0..stack.n_items()).any(|i| stack.item(i).as_ref() == Some(page.upcast_ref())) {
                return;
            }
            let mut editor = ui.editor.borrow_mut();
            if editor.as_ref().is_some_and(|e| &e.page == page) {
                *editor = None;
            }
        }
    });
    *ui.editor.borrow_mut() = Some(Editor {
        id: id.to_owned(),
        page: page.clone(),
        steps,
        rows: RefCell::default(),
        adding,
    });
    ui.nav.push(&page);
    refresh(ui);
}

/// Change the stored chains with `change` and write them.
fn edit(ui: &Weak<ProcessingUi>, id: &str, change: impl FnOnce(&mut Processing)) {
    let Some(ui) = ui.upgrade() else { return };
    let mut processing = ui.processing();
    if processing.chain(id).is_none() {
        return;
    }
    change(&mut processing);
    ui.write(&processing);
}

/// Change step `index` of chain `id` with `change`.
fn edit_steps(ui: &Weak<ProcessingUi>, id: &str, change: impl FnOnce(&mut Vec<ChainStep>)) {
    edit(ui, id, |processing| {
        if let Some(chain) = processing.chains.iter_mut().find(|c| c.id == id) {
            change(&mut chain.steps);
        }
    });
}

/// Show the open editor's chain as stored; close it once the chain is gone.
pub fn refresh(ui: &Rc<ProcessingUi>) {
    let chain = {
        let editor = ui.editor.borrow();
        let Some(editor) = editor.as_ref() else {
            return;
        };
        ui.processing().chain(&editor.id).cloned()
    };
    let Some(chain) = chain else {
        ui.nav.pop();
        return;
    };
    let editor = ui.editor.borrow();
    let Some(editor) = editor.as_ref() else {
        return;
    };
    editor.page.set_title(&chain.name);
    let focused = editor
        .page
        .root()
        .and_then(|root| gtk::prelude::GtkWindowExt::focus(root.downcast_ref::<gtk::Window>()?))
        .map(|widget| widget.widget_name().to_string());

    for row in editor.rows.borrow_mut().drain(..) {
        editor.steps.remove(&row);
    }
    let world = ui.world();
    let lines = chain_view::lines(&chain, &ui.dictated(), &world);
    let last = chain.steps.len().saturating_sub(1);
    for (index, (step, line)) in chain.steps.iter().zip(&lines).enumerate() {
        let targets = chain_view::targets_at(&chain, index, &ui.dictated(), &world);
        let row = step_row(ui, &editor.id, index, last, (step, targets), line, &world);
        editor.steps.add(&row);
        editor.rows.borrow_mut().push(row);
    }
    editor.adding.fill(ui, &chain, &world);

    let focused = focused.filter(|name| name.starts_with("step-"));
    if let Some(widget) = focused.and_then(|name| find_named(editor.steps.upcast_ref(), &name)) {
        widget.grab_focus();
    }
}

/// A step's row: a combo of its targets when it has one, else a plain row.
fn step_row(
    ui: &Rc<ProcessingUi>,
    id: &str,
    index: usize,
    last: usize,
    (step, mut targets): (&ChainStep, Vec<String>),
    line: &Line,
    world: &World,
) -> adw::PreferencesRow {
    let title = world.label(&step.task);
    let mut subtitle = state_text(line);
    if ui.reaches_network(line.snaps.iter()) {
        subtitle = format!(
            "{subtitle} · {}",
            gettextrs::gettext("Can reach the internet")
        );
    }
    let row: adw::ActionRow = match step.params.get("to") {
        Some(to) => {
            // What the step is set to stays listed even once it does nothing.
            if !targets.contains(to) {
                targets.insert(0, to.clone());
            }
            let names: Vec<String> = targets.iter().map(|t| chain_view::tongue_name(t)).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let combo = adw::ComboRow::builder()
                .title(&title)
                .subtitle(&subtitle)
                .model(&gtk::StringList::new(&names))
                .enable_search(true)
                .expression(gtk::PropertyExpression::new(
                    gtk::StringObject::static_type(),
                    None::<gtk::Expression>,
                    "string",
                ))
                .build();
            let at = targets.iter().position(|t| t == to).unwrap_or_default();
            combo.set_selected(u32::try_from(at).unwrap_or_default());
            combo.set_widget_name(&format!("step-{index}-to"));
            combo.connect_selected_notify({
                let (ui, id) = (Rc::downgrade(ui), id.to_owned());
                move |combo| {
                    let Some(to) = targets.get(combo.selected() as usize).cloned() else {
                        return;
                    };
                    edit_steps(&ui, &id, |steps| {
                        steps[index].params.insert("to".into(), to);
                    });
                }
            });
            combo.upcast()
        }
        None => adw::ActionRow::builder()
            .title(&title)
            .subtitle(&subtitle)
            .build(),
    };
    row.set_use_markup(false);
    if let State::Needs(components) = &line.state {
        install_button(ui, &row, &title, components);
    }

    let switch = gtk::Switch::builder()
        .active(step.on)
        .valign(gtk::Align::Center)
        .tooltip_text(gettextrs::gettext("Use This Step"))
        .name(format!("step-{index}-on"))
        .build();
    switch.connect_active_notify({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |switch| {
            let on = switch.is_active();
            edit_steps(&ui, &id, |steps| steps[index].on = on);
        }
    });
    row.add_suffix(&switch);
    let button = |icon: &str, tooltip: String, name: &str, sensitive: bool| {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(&tooltip)
            .valign(gtk::Align::Center)
            .sensitive(sensitive)
            .name(format!("step-{index}-{name}"))
            .build();
        button.add_css_class("flat");
        button.update_property(&[gtk::accessible::Property::Label(&tooltip)]);
        row.add_suffix(&button);
        button
    };
    let moves = [
        (
            button(
                "go-up-symbolic",
                gettextrs::gettext("Move Up"),
                "up",
                index > 0,
            ),
            index.wrapping_sub(1),
        ),
        (
            button(
                "go-down-symbolic",
                gettextrs::gettext("Move Down"),
                "down",
                index < last,
            ),
            index + 1,
        ),
    ];
    for (button, to) in moves {
        button.connect_clicked({
            let (ui, id) = (Rc::downgrade(ui), id.to_owned());
            move |_| edit_steps(&ui, &id, |steps| steps.swap(index, to))
        });
    }
    button(
        "user-trash-symbolic",
        gettextrs::gettext("Remove"),
        "remove",
        true,
    )
    .connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_| {
            edit_steps(&ui, &id, |steps| {
                steps.remove(index);
            });
        }
    });
    row.upcast()
}

/// The button that installs what a step needs from the first snap it needs
/// something of, or a spinner while that snap's install runs.
fn install_button(
    ui: &Rc<ProcessingUi>,
    row: &adw::ActionRow,
    step: &str,
    components: &[Component],
) {
    let Some(snap) = components.first().map(|c| c.snap.clone()) else {
        return;
    };
    if ui.busy_with(&snap) {
        row.add_suffix(&gtk::Spinner::builder().spinning(true).build());
        return;
    }
    let wanted: Vec<String> = components
        .iter()
        .filter(|c| c.snap == snap && !c.component.is_empty())
        .map(|c| c.component.clone())
        .collect();
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .sensitive(!ui.busy())
        .build();
    // TRANSLATORS: {step} is a processing step, such as "Translate".
    let name = gettextrs::gettext("Install {step}").replace("{step}", step);
    crate::processing_ui::name_button(&button, &name);
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(&snap, Action::Install(wanted.clone()));
            }
        }
    });
    row.add_suffix(&button);
}

/// What a step does in its place, for its subtitle.
fn state_text(line: &Line) -> String {
    let reads = chain_view::tongue_name(&line.reads.to_string());
    let frame = match &line.state {
        State::Off => return gettextrs::gettext("Off"),
        State::Needs(_) => return gettextrs::gettext("Needs a download"),
        State::Unknown => return gettextrs::gettext("No installed provider offers this step"),
        // TRANSLATORS: {language} is the language the step's text is in.
        State::Ready => gettextrs::gettext("Reads {language}"),
        // TRANSLATORS: {language} is the language the step's text is in.
        State::Already => gettextrs::gettext("Nothing to do: already {language}"),
        // TRANSLATORS: {language} is the language the step's text is in.
        State::Unavailable => gettextrs::gettext("Cannot run on {language}"),
    };
    frame.replace("{language}", &reads)
}

fn find_named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    find(root, &|w| w.widget_name() == name)
}

fn find(root: &gtk::Widget, wanted: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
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
