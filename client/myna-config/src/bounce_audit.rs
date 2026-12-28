//! The daemon leaves the bus and returns within a second, and Settings
//! hears its state go away and come back. A press is clicked a quarter of
//! a second after it is made, by keyboard or assistive technology, and GTK
//! drops it if the button leaves its window meanwhile: so a bounce that
//! brings back what was there must not take one widget off the screen.

use crate::captions_live::{Live, Standing};
use crate::processing_ui::ProcessingUi;
use crate::processing_ui::tests::{all, installed, pump, settle, settle_layout};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_graphs::graphs::{Graphs, Kind};
use std::cell::RefCell;
use std::rc::Rc;

/// Wait for the followers of the daemon's properties to say their first
/// word, which is that no daemon answers, before a test sets the state it
/// audits.
fn quiet(ui: &Rc<ProcessingUi>) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ui.heard.get() < 3 && std::time::Instant::now() < end {
        pump(10);
    }
    assert!(ui.heard.get() >= 3, "the daemon was not heard of");
}

/// What a person can press, flip or choose.
fn pressable(widget: &gtk::Widget) -> bool {
    widget.is::<gtk::Button>()
        || widget.is::<gtk::CheckButton>()
        || widget.is::<gtk::Switch>()
        || widget.is::<gtk::DropDown>()
        || widget.is::<gtk::MenuButton>()
        || widget
            .downcast_ref::<gtk::ListBoxRow>()
            .is_some_and(gtk::ListBoxRow::is_activatable)
}

fn describe_widget(widget: &gtk::Widget) -> String {
    let row = widget
        .ancestor(adw::PreferencesRow::static_type())
        .and_downcast::<adw::PreferencesRow>()
        .map(|row| row.title().to_string())
        .unwrap_or_default();
    let label = widget
        .downcast_ref::<gtk::Button>()
        .and_then(gtk::Button::label)
        .unwrap_or_default();
    format!(
        "{} {:?} in row {row:?}",
        widget.type_().name(),
        label.as_str()
    )
}

/// The daemon's state as a running one has it: served models, voices, the
/// speaker identifier, live captions and the connected models.
fn populate(ui: &Rc<ProcessingUi>) {
    let served = |provider: &str| myna_graphs::text_wire::Served {
        provider: provider.into(),
        models: Vec::new(),
        tasks: Vec::new(),
    };
    *ui.served.borrow_mut() = vec![served("myna-translation"), served("myna-text")];
    *ui.voices.borrow_mut() = vec![myna_core::voice_wire::Voice {
        id: "voice-en".into(),
        language: "en-US".into(),
        name: "English".into(),
    }];
    *ui.diarizing.borrow_mut() = Some(true);
    ui.live.replace(Some(
        Graphs::shipped()
            .graphs
            .iter()
            .map(|g| Live {
                id: g.id.clone(),
                status: Standing::Listening,
                message: String::new(),
                save: String::new(),
            })
            .collect(),
    ));
    let standing = myna_control::text_install::Standing {
        installed: true,
        connected: true,
        network: false,
    };
    for snap in ["myna-translation", "myna-text"] {
        ui.standings.borrow_mut().insert(snap.into(), standing);
    }
    *ui.models.borrow_mut() = vec!["myna-parakeet".into()];
}

/// Everything the daemon's leaving takes away, then its return: heard as
/// Settings hears it.
fn bounce(ui: &Rc<ProcessingUi>) {
    let served = ui.served.borrow().clone();
    let voices = ui.voices.borrow().clone();
    let diarizing = *ui.diarizing.borrow();
    let live = ui.live.borrow().clone();
    let models = ui.models.borrow().clone();
    ui.hear("served", |ui| &ui.served, Vec::new(), true);
    ui.hear("voices", |ui| &ui.voices, Vec::new(), true);
    ui.hear("diarizing", |ui| &ui.diarizing, None, true);
    ui.set_live(None);
    ui.set_models(Vec::new());
    pump(100);
    ui.hear("served", |ui| &ui.served, served, false);
    ui.hear("voices", |ui| &ui.voices, voices, false);
    ui.hear("diarizing", |ui| &ui.diarizing, diarizing, false);
    ui.set_live(live);
    ui.set_models(models);
}

/// What of the pressable widgets `place` held left their window while
/// `act` ran and the main loop settled.
pub(crate) fn unrealized_during(place: &gtk::Widget, act: impl FnOnce()) -> Vec<String> {
    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(1200)
        .build();
    window.set_child(Some(place));
    window.present();
    settle_layout(&window);
    let mut inside = Vec::new();
    all(place, &mut inside);
    let gone = Rc::new(RefCell::new(Vec::new()));
    let watched: Vec<_> = inside.iter().filter(|w| pressable(w)).collect();
    assert!(!watched.is_empty(), "nothing to press on the page");
    for widget in watched {
        let (gone, name) = (Rc::clone(&gone), describe_widget(widget));
        widget.connect_unrealize(move |_| gone.borrow_mut().push(name.clone()));
    }
    act();
    settle();
    let found = gone.borrow().clone();
    window.set_child(gtk::Widget::NONE);
    window.destroy();
    found
}

fn audit(pages: Vec<(String, Rc<ProcessingUi>, gtk::Widget)>) {
    let mut found = Vec::new();
    for (name, ui, place) in pages {
        for widget in unrealized_during(&place, || bounce(&ui)) {
            found.push(format!("{name}: {widget}"));
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

fn populated(
    build: impl Fn() -> (Rc<ProcessingUi>, gtk::Widget),
) -> (Rc<ProcessingUi>, gtk::Widget) {
    let (ui, place) = build();
    quiet(&ui);
    populate(&ui);
    ui.refresh();
    (ui, place)
}

#[test]
fn a_daemon_bounce_leaves_the_setups_page_in_place() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page) = populated(|| {
            let (ui, page) = installed(&Graphs::shipped());
            (ui, page.upcast())
        });
        audit(vec![("Setups".into(), ui, page)]);
    });
}

/// The shipped setups, and a captions and a file setup besides.
fn with_kinds() -> Graphs {
    let mut graphs = Graphs::shipped();
    for (id, kind) in [("Subs", Kind::Captions), ("Files", Kind::File)] {
        let mut other = myna_graphs::graphs::Graph::new(id, id, vec![]);
        other.kind = kind;
        graphs.graphs.push(other);
    }
    graphs
}

#[test]
fn a_daemon_bounce_leaves_each_kind_tab_in_place() {
    crate::ui::on_gtk_thread(|| {
        let pages = [Kind::Dictation, Kind::Captions, Kind::File]
            .into_iter()
            .map(|kind| {
                let (ui, nav) = populated(|| {
                    let (ui, _page) = installed(&with_kinds());
                    let nav = adw::NavigationView::new();
                    crate::kind_tabs::install(&ui, &nav, kind);
                    (ui, nav.upcast())
                });
                ui.settings
                    .set_strv(
                        myna_graphs::graphs::KEY_ENABLED_CAPTIONS,
                        ["Subs"].as_slice(),
                    )
                    .unwrap();
                (format!("{kind:?}"), ui, nav)
            })
            .collect();
        audit(pages);
    });
}

#[test]
fn a_daemon_bounce_leaves_each_setup_editor_in_place() {
    crate::ui::on_gtk_thread(|| {
        let pages = [Kind::Dictation, Kind::Captions, Kind::File]
            .into_iter()
            .map(|kind| {
                let (ui, _page) = installed(&Graphs::shipped());
                quiet(&ui);
                populate(&ui);
                ui.add_graph(kind);
                settle();
                let nav = ui.nav().upcast();
                (format!("{kind:?}"), ui, nav)
            })
            .collect();
        audit(pages);
    });
}

#[test]
fn a_daemon_bounce_leaves_each_ready_made_editor_in_place() {
    crate::ui::on_gtk_thread(|| {
        let pages = ["clean-and-tidy", "another-language", "interpreter"]
            .into_iter()
            .map(|id| {
                let (ui, _page) = installed(&Graphs::shipped());
                quiet(&ui);
                populate(&ui);
                crate::graph_editor_ui::open(&ui, id);
                settle();
                let nav = ui.nav().upcast();
                (id.to_owned(), ui, nav)
            })
            .collect();
        audit(pages);
    });
}

#[test]
fn a_daemon_bounce_leaves_the_plugins_page_in_place() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        quiet(&ui);
        populate(&ui);
        crate::plugins_ui::open(&ui, None);
        settle();
        let nav = ui.nav().upcast();
        audit(vec![("Plugins".into(), ui, nav)]);
    });
}

#[test]
fn a_daemon_that_stays_away_is_believed_after_the_grace() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        quiet(&ui);
        populate(&ui);
        ui.hear("served", |ui| &ui.served, Vec::new(), true);
        assert!(!ui.served.borrow().is_empty(), "held, not yet believed");
        pump(700);
        assert!(ui.served.borrow().is_empty(), "away for good: believed");
    });
}

#[test]
fn removing_the_last_add_on_shows_at_once() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        quiet(&ui);
        populate(&ui);
        ui.forget_removed("myna-translation", None);
        assert_eq!(ui.served.borrow().len(), 1, "one add-on left, at once");
        ui.forget_removed("myna-text", None);
        assert!(ui.served.borrow().is_empty(), "the last one gone, at once");
        ui.hear("served", |ui| &ui.served, Vec::new(), true);
        assert!(ui.settling.borrow().is_empty(), "nothing is waiting");
    });
}

#[test]
fn a_list_that_shrinks_but_keeps_a_provider_applies_at_once() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        quiet(&ui);
        populate(&ui);
        let fewer = vec![ui.served.borrow()[0].clone()];
        ui.hear("served", |ui| &ui.served, fewer, false);
        assert_eq!(ui.served.borrow().len(), 1);
    });
}
