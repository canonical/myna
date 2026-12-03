//! A graph's editor: its name, the language its steps assume the
//! dictation is in and why, then its steps, one row each
//! (`step_list_view`). Steps are added on the Add Step page. Every change
//! is written at once.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::add_step_ui::AddStep;
use crate::graph_edit::{self, Edit};
use crate::processing_ui::ProcessingUi;
use crate::step_list_view;

/// The open editor: the graph it edits and the group its steps fill.
pub struct Editor {
    pub id: String,
    pub(crate) page: adw::NavigationPage,
    steps: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::PreferencesRow>>,
    /// The Add Step page, refilled with the steps.
    adding: Rc<AddStep>,
    /// The spoken language: none, then [`graphs_view::spoken_languages`].
    language: adw::ComboRow,
    languages: Vec<String>,
    /// Said when no step switched on can run, with its ask button.
    idle: adw::PreferencesGroup,
    banner: adw::Banner,
    ask: Rc<RefCell<String>>,
}

/// Push the editor of graph `id`.
pub fn open(ui: &Rc<ProcessingUi>, id: &str) {
    let Some(graph) = ui.processing().graph(id).cloned() else {
        return;
    };
    let name = adw::EntryRow::builder()
        .title(gettextrs::gettext("Name"))
        .text(&graph.name)
        .show_apply_button(true)
        .build();
    name.connect_apply({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |entry| {
            let name = entry.text().to_string();
            edit(&ui, &id, Edit::Rename(name));
        }
    });
    let named = adw::PreferencesGroup::new();
    named.add(&name);

    let languages = crate::graphs_view::spoken_languages();
    let mut names = vec![crate::graphs_view::system_entry(
        &crate::graphs_view::system_language_names(),
    )];
    names.extend(
        languages
            .iter()
            .map(|tag| crate::step_view::tongue_name(tag)),
    );
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let language = adw::ComboRow::builder()
        .title(gettextrs::gettext("You speak"))
        .model(&gtk::StringList::new(&names))
        .enable_search(true)
        .expression(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            None::<gtk::Expression>,
            "string",
        ))
        .use_subtitle(false)
        .build();
    language.set_widget_name("spoken-language");
    language.connect_selected_notify({
        let (ui, languages) = (Rc::downgrade(ui), languages.clone());
        move |combo| {
            let Some(ui) = ui.upgrade() else { return };
            let tag = match combo.selected() {
                0 => String::new(),
                n => languages.get(n as usize - 1).cloned().unwrap_or_default(),
            };
            let key = myna_core::settings::KEY_LANGUAGE;
            if ui.settings.string(key) != tag.as_str() {
                if let Err(e) = ui.settings.set_string(key, &tag) {
                    gtk::glib::g_warning!(crate::LOG_DOMAIN, "language not saved: {e}");
                }
            }
        }
    });
    let assumed = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Language"))
        .description(gettextrs::gettext(
            "The steps take your words to be in this language. It is the spoken language setting, which Whisper also listens for; other models hear any language they know.",
        ))
        .build();
    assumed.add(&language);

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
        .label(gettextrs::gettext("Delete Setup"))
        .halign(gtk::Align::Center)
        .build();
    delete.add_css_class("destructive-action");
    delete.add_css_class("pill");
    delete.connect_clicked({
        let (ui, id) = (Rc::downgrade(ui), id.to_owned());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.nav.pop();
                ui.delete(&id);
            }
        }
    });
    let deleting = adw::PreferencesGroup::new();
    deleting.add(&delete);

    let banner = adw::Banner::builder()
        .use_markup(false)
        .button_label(" ")
        .build();
    let ask = Rc::new(RefCell::new(String::new()));
    banner.connect_button_clicked({
        let ask = ask.clone();
        move |banner| crate::processing_ui::open_web(banner.upcast_ref(), &ask.borrow())
    });
    let idle = adw::PreferencesGroup::new();
    idle.add(&banner);
    idle.set_visible(false);

    let content = adw::PreferencesPage::new();
    content.add(&idle);
    content.add(&named);
    content.add(&assumed);
    content.add(&steps);
    content.add(&deleting);
    let page = crate::processing_ui::subpage(&graph.name, &content);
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
        language,
        languages,
        idle,
        banner,
        ask,
    });
    ui.nav.push(&page);
    refresh(ui);
    // The name is for renaming on purpose: the page opens on the language,
    // where a stray keystroke changes nothing.
    gtk::glib::idle_add_local_once({
        let language = ui.editor.borrow().as_ref().map(|e| e.language.clone());
        move || {
            if let Some(language) = language {
                language.grab_focus();
            }
            name.select_region(0, 0);
        }
    });
}

/// Make `change` to graph `id` and write it.
/// Push the editor of graph `id` and its Add Step page over it, so Back
/// lands on the steps with the one just added.
pub fn open_adding(ui: &Rc<ProcessingUi>, id: &str) {
    open(ui, id);
    let adding = ui.editor.borrow().as_ref().map(|e| e.adding.clone());
    if let Some(adding) = adding {
        adding.reset();
        ui.nav.push(&adding.page);
    }
}

pub fn edit(ui: &Weak<ProcessingUi>, id: &str, change: Edit) {
    let Some(ui) = ui.upgrade() else { return };
    let mut processing = ui.processing();
    if graph_edit::apply(&mut processing, id, change) {
        ui.write(&processing);
    }
}

/// Show the open editor's graph as stored; close it once the graph is gone.
pub fn refresh(ui: &Rc<ProcessingUi>) {
    let graph = {
        let editor = ui.editor.borrow();
        let Some(editor) = editor.as_ref() else {
            return;
        };
        ui.processing().graph(&editor.id).cloned()
    };
    let Some(graph) = graph else {
        ui.nav.pop();
        return;
    };
    let editor = ui.editor.borrow();
    let Some(editor) = editor.as_ref() else {
        return;
    };
    editor.page.set_title(&graph.name);
    let focused = editor
        .page
        .root()
        .and_then(|root| gtk::prelude::GtkWindowExt::focus(root.downcast_ref::<gtk::Window>()?))
        .map(|widget| widget.widget_name().to_string());

    for row in editor.rows.borrow_mut().drain(..) {
        editor.steps.remove(&row);
    }
    let world = ui.world();
    let shown = graph_edit::steps(&graph, &ui.dictated(), &world, |snaps| {
        ui.reaches_network(snaps.iter())
    });
    let idle = graph_edit::idle(&shown, &ui.dictated());
    editor.idle.set_visible(idle.is_some());
    if let Some(idle) = &idle {
        editor.banner.set_title(&idle.note);
        let request = idle.request.as_ref();
        *editor.ask.borrow_mut() = request.map(|r| r.url.clone()).unwrap_or_default();
        editor.banner.set_button_label(
            request
                .map(|r| crate::graphs_view::ask_for(&r.language))
                .as_deref(),
        );
        editor.banner.set_revealed(true);
        crate::processing_ui::describe(editor.banner.upcast_ref(), &idle.note);
    }
    for row in step_list_view::rows(ui, &editor.id, shown) {
        editor.steps.add(&row);
        editor.rows.borrow_mut().push(row);
    }
    editor.adding.fill(ui, &graph, &world);

    let stored = ui.settings.string(myna_core::settings::KEY_LANGUAGE);
    let (_, why) = crate::graphs_view::assumed(&stored);
    let selected = if stored.is_empty() {
        Some(0)
    } else {
        editor
            .languages
            .iter()
            .position(|tag| *tag == stored.as_str())
            .map(|i| i + 1)
    };
    if let Some(selected) = selected.and_then(|i| u32::try_from(i).ok()) {
        if editor.language.selected() != selected {
            editor.language.set_selected(selected);
        }
    }
    editor
        .language
        .set_subtitle(&crate::markup::escape_markup(&why));
    crate::processing_ui::describe(editor.language.upcast_ref(), &why);

    let focused = focused.filter(|name| name.starts_with("step-"));
    if let Some(widget) = focused.and_then(|name| find_named(editor.steps.upcast_ref(), &name)) {
        widget.grab_focus();
    }
}

pub(crate) fn find_named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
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
