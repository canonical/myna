//! Past Dictations, a page of its own reached from the last row of the
//! Dictation tab, apart from the settings: the switch that keeps a record,
//! how long, then what was recorded, newest first, each dictation to copy and,
//! opened, what was heard and what each step did. The record is the daemon's
//! (`myna_settings::history`), followed as it grows.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_settings::history::{self, Entry, Outcome};

use crate::processing_ui::ProcessingUi;

mod view;

/// How many dictations show at first, and how many each Show More adds.
const FIRST: usize = 20;
const MORE: usize = 20;

#[expect(
    clippy::struct_field_names,
    reason = "root PreferencesGroup widget field is naturally named group"
)]
struct Group {
    group: adw::PreferencesGroup,
    clear: gtk::Button,
    rows: RefCell<Vec<gtk::Widget>>,
    shown: Cell<usize>,
    /// How many times Clear was pressed: only the last one's toast may destroy.
    cleared: Cell<u32>,
    path: Option<std::path::PathBuf>,
    /// Kept so the record stays followed while the group lives.
    monitor: Option<gio::FileMonitor>,
}

/// Add the row that opens Past Dictations to the end of `settings`.
pub fn install(ui: &Rc<ProcessingUi>, settings: &adw::PreferencesPage) {
    let page = adw::PreferencesPage::new();
    let pushed = crate::processing_ui::subpage(&gettextrs::gettext("Past Dictations"), &page);
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Past Dictations"))
        .activatable(true)
        .build();
    let arrow = crate::ui::chevron();
    arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.add_suffix(&arrow);
    row.connect_activated({
        let (ui, pushed) = (Rc::downgrade(ui), pushed.clone());
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.nav().push(&pushed);
            }
        }
    });
    let says = {
        let (row, settings) = (row.downgrade(), ui.settings.clone());
        move || {
            let Some(row) = row.upgrade() else { return };
            let said = if settings.boolean(history::KEY_PROCESSING_HISTORY) {
                gettextrs::gettext("Kept on this computer")
            } else {
                gettextrs::gettext("Not kept")
            };
            row.set_subtitle(&said);
            crate::processing_ui::describe(row.upcast_ref(), &said);
        }
    };
    says();
    ui.settings
        .connect_changed(Some(history::KEY_PROCESSING_HISTORY), move |_, _| says());
    let link = adw::PreferencesGroup::new();
    link.add(&row);
    settings.add(&link);
    fill(ui, &page);
}

/// The record's switch, how long it keeps, and the dictations, on `page`.
fn fill(ui: &Rc<ProcessingUi>, page: &adw::PreferencesPage) {
    let clear = gtk::Button::builder()
        .label(gettextrs::gettext("Clear"))
        .valign(gtk::Align::Center)
        .build();
    clear.add_css_class("flat");
    clear.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Clear Past Dictations",
    ))]);
    let group = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Record"))
        .header_suffix(&clear)
        .build();
    let keep = adw::SwitchRow::builder()
        .title(gettextrs::gettext("Keep a Record"))
        .subtitle(gettextrs::gettext(
            "Saves what you dictate and its recording on this computer only",
        ))
        .build();
    ui.settings
        .bind(history::KEY_PROCESSING_HISTORY, &keep, "active")
        .build();
    group.add(&keep);
    group.add(&keep_for(&ui.settings));
    page.add(&group);

    let path = myna_control::ports::history_path();
    let monitor = path.as_ref().and_then(|path| {
        gio::File::for_path(path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok()
    });
    let this = Rc::new(Group {
        group: group.clone(),
        clear: clear.clone(),
        rows: RefCell::default(),
        shown: Cell::new(FIRST),
        cleared: Cell::new(0),
        path,
        monitor,
    });
    if let Some(monitor) = &this.monitor {
        let (this, ui) = (Rc::downgrade(&this), Rc::downgrade(ui));
        monitor.connect_changed(move |_, _, _, _| refresh(&this, &ui));
    }
    ui.settings
        .connect_changed(Some(history::KEY_PROCESSING_HISTORY), {
            let (this, ui) = (Rc::downgrade(&this), Rc::downgrade(ui));
            move |_, _| refresh(&this, &ui)
        });
    clear.connect_clicked({
        let (this, ui) = (Rc::downgrade(&this), Rc::downgrade(ui));
        move |_| {
            let Some(group) = this.upgrade() else { return };
            let Some(path) = group.path.clone() else {
                return;
            };
            if let Err(e) = history::hold_back(&path) {
                glib::g_warning!(crate::LOG_DOMAIN, "record not cleared: {e}");
            }
            group.cleared.set(group.cleared.get() + 1);
            let serial = group.cleared.get();
            refresh(&this, &ui);
            let Some(ui_rc) = ui.upgrade() else { return };
            let toast = crate::ui::undo_toast(&gettextrs::gettext("Cleared Past Dictations"));
            toast.connect_button_clicked({
                let (path, this, ui) = (path.clone(), Weak::clone(&this), Weak::clone(&ui));
                move |_| {
                    if let Err(e) = history::put_back(&path) {
                        glib::g_warning!(crate::LOG_DOMAIN, "record not restored: {e}");
                    }
                    refresh(&this, &ui);
                }
            });
            // Whatever ends the toast, an undone clear has nothing left to destroy.
            let on_dismiss = Weak::clone(&this);
            toast.connect_dismissed(move |_| {
                let latest = on_dismiss
                    .upgrade()
                    .is_none_or(|g| g.cleared.get() == serial);
                if !latest {
                    return;
                }
                if let Err(e) = history::discard_held(&path) {
                    glib::g_warning!(crate::LOG_DOMAIN, "cleared record not removed: {e}");
                }
            });
            ui_rc.overlay.add_toast(toast);
        }
    });
    show(&this, ui);
    // The group, and with it the monitor, lives as long as its widget.
    group.connect_destroy(move |_| {
        if let Some(path) = this.path.as_deref() {
            drop(history::discard_held(path));
        }
    });
}

fn refresh(group: &Weak<Group>, ui: &Weak<ProcessingUi>) {
    if let (Some(group), Some(ui)) = (group.upgrade(), ui.upgrade()) {
        show(&group, &ui);
    }
}

fn show(this: &Rc<Group>, ui: &Rc<ProcessingUi>) {
    for row in this.rows.borrow_mut().drain(..) {
        this.group.remove(&row);
    }
    let entries = this.path.as_deref().map(history::read).unwrap_or_default();
    this.clear.set_visible(!entries.is_empty());
    let mut rows: Vec<gtk::Widget> = Vec::new();
    if entries.is_empty() {
        if ui.settings.boolean(history::KEY_PROCESSING_HISTORY) {
            let none = adw::ActionRow::builder()
                .title(gettextrs::gettext("Nothing recorded yet"))
                .build();
            rows.push(none.upcast());
        }
    } else {
        let world = ui.world();
        let shown = entries.iter().take(this.shown.get());
        rows.extend(shown.map(|entry| entry_row(ui, entry, &world).upcast()));
    }
    if entries.len() > this.shown.get() {
        let more = adw::ActionRow::builder()
            .title(gettextrs::gettext("Show More"))
            .activatable(true)
            .build();
        more.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
        more.connect_activated({
            let (this, ui) = (Rc::downgrade(this), Rc::downgrade(ui));
            move |_| {
                if let Some(this) = this.upgrade() {
                    this.shown.set(this.shown.get() + MORE);
                }
                refresh(&this, &ui);
            }
        });
        rows.push(more.upcast());
    }
    for row in &rows {
        this.group.add(row);
    }
    *this.rows.borrow_mut() = rows;
}

/// A button labelled `name` that puts `text` on the clipboard.
fn copy_button(ui: &Rc<ProcessingUi>, text: &str, name: &str) -> gtk::Button {
    let content = adw::ButtonContent::builder()
        .icon_name("edit-copy-symbolic")
        .label(name)
        .build();
    let button = gtk::Button::builder()
        .child(&content)
        .valign(gtk::Align::Center)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button.connect_clicked({
        let (ui, text) = (Rc::downgrade(ui), text.to_owned());
        move |button| {
            button.clipboard().set_text(&text);
            if let Some(ui) = ui.upgrade() {
                ui.overlay
                    .add_toast(adw::Toast::new(&gettextrs::gettext("Copied")));
            }
        }
    });
    button
}

/// What can be done with the recording at `path`: play it, or copy where it
/// is, to hand it to something else.
fn recording_buttons(ui: &Rc<ProcessingUi>, path: &std::path::Path) -> [gtk::Button; 2] {
    let place = path.to_string_lossy();
    [
        play_button(path),
        copy_button(ui, &place, &gettextrs::gettext("Copy Path")),
    ]
}

/// A button that opens the recording at `path` in the audio player.
fn play_button(path: &std::path::Path) -> gtk::Button {
    let name = gettextrs::gettext("Play Recording");
    let content = adw::ButtonContent::builder()
        .icon_name("media-playback-start-symbolic")
        .label(&name)
        .build();
    let button = gtk::Button::builder()
        .child(&content)
        .valign(gtk::Align::Center)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    let file = gio::File::for_path(path);
    button.connect_clicked(move |button| {
        let window = button.root().and_downcast::<gtk::Window>();
        let toast = button.ancestor(adw::ToastOverlay::static_type());
        // With no app for the file the launcher can end without a word.
        if !has_player(&file) {
            if let Some(overlay) = toast.and_downcast::<adw::ToastOverlay>() {
                overlay.add_toast(crate::ui::error_toast(&gettextrs::gettext(
                    "No app is installed to play recordings. Copy Path gives where it is.",
                )));
            }
            return;
        }
        gtk::FileLauncher::new(Some(&file)).launch(
            window.as_ref(),
            gio::Cancellable::NONE,
            move |result| {
                if result.is_err() {
                    if let Some(overlay) = toast.and_downcast::<adw::ToastOverlay>() {
                        overlay.add_toast(crate::ui::error_toast(&gettextrs::gettext(
                            "Could not play the recording",
                        )));
                    }
                }
            },
        );
    });
    button
}

/// Whether some app is installed that opens `file`.
fn has_player(file: &gio::File) -> bool {
    let (kind, _) = gio::content_type_guess(file.path(), None::<&[u8]>);
    gio::AppInfo::default_for_type(&kind, false).is_some()
        || !gio::AppInfo::all_for_type(&kind).is_empty()
}

/// Where text starts in a label (`xalign`): the left for a left-to-right
/// script, the right for Arabic or Persian, whatever the interface says.
fn start_of(text: &str) -> f32 {
    if gtk::pango::find_base_dir(text) == gtk::pango::Direction::Rtl {
        1.0
    } else {
        0.0
    }
}

/// A row titled `title` showing `text` against `from`: marked up where it
/// changed, plain with a "No changes" tag where it did not. `meta` is a
/// dimmed line below. The row's accessible description gives the text and
/// its changes in words, which strike and underline cannot.
fn marked_row(title: &str, from: Option<&str>, text: &str, meta: &str) -> gtk::ListBoxRow {
    marked(title, from, text, &[], meta, false)
}

/// A step's row: like [`marked_row`], but a step that changed nothing says
/// so without repeating the text the rows above already show, and any
/// spoken commands that fired are named beside the diff.
fn step_row(title: &str, from: &str, text: &str, fired: &[String], meta: &str) -> gtk::ListBoxRow {
    marked(title, Some(from), text, fired, meta, true)
}

fn marked(
    title: &str,
    from: Option<&str>,
    text: &str,
    fired: &[String],
    meta: &str,
    brief: bool,
) -> gtk::ListBoxRow {
    let block = from.map(|from| view::block(from, text));
    let text = if brief && block.as_ref().is_some_and(|b| !b.changed) {
        ""
    } else {
        text
    };
    let markup = match &block {
        Some(b) if b.changed => b.markup.clone(),
        _ => myna_control::markup::escape_markup(text),
    };
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .build();
    heading.add_css_class("heading");
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    top.append(&heading);
    let body = gtk::Label::builder()
        .use_markup(true)
        .label(&markup)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(start_of(text))
        .selectable(true)
        .build();
    body.set_widget_name("body");
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    let mut said = Vec::new();
    if !text.is_empty() {
        said.push(text.to_owned());
    }
    match &block {
        Some(b) if b.changed => said.push(b.said.clone()),
        Some(_) => {
            let none = gettextrs::gettext("No changes");
            let tag = gtk::Label::new(Some(&none));
            tag.add_css_class("dim-label");
            tag.set_widget_name("no-changes");
            top.append(&tag);
            said.push(none);
        }
        None => {}
    }
    column.append(&top);
    if !text.is_empty() {
        column.append(&body);
    }
    let commands = view::commands(fired);
    if !commands.is_empty() {
        let line = gtk::Label::builder()
            .label(&commands)
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        line.add_css_class("caption");
        line.add_css_class("dim-label");
        line.set_widget_name("fired-commands");
        column.append(&line);
        said.push(commands);
    }
    if !meta.is_empty() {
        let line = gtk::Label::builder()
            .label(meta)
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        line.add_css_class("caption");
        line.add_css_class("dim-label");
        column.append(&line);
        said.push(meta.to_owned());
    }
    let row = gtk::ListBoxRow::builder()
        .child(&column)
        .activatable(false)
        .selectable(false)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(title)]);
    crate::processing_ui::describe(row.upcast_ref(), &said.join(". "));
    row
}

pub(crate) fn entry_row(
    ui: &Rc<ProcessingUi>,
    entry: &Entry,
    world: &myna_control::step_view::World,
) -> adw::ExpanderRow {
    let when = i64::try_from(entry.time)
        .ok()
        .and_then(|time| glib::DateTime::from_unix_local(time).ok())
        .and_then(|time| time.format("%x %R").ok())
        .map(|time| time.to_string())
        .unwrap_or_default();
    let mut about = vec![when];
    if !entry.graph.1.is_empty() {
        about.push(entry.graph.1.clone());
    }
    if !entry.model.is_empty() {
        let model = myna_control::model_family::model_family(&entry.model).name;
        about.push(if entry.engine.is_empty() {
            model
        } else {
            format!(
                "{model} ({})",
                myna_control::engine_row::engine_label(&entry.engine)
            )
        });
    }
    match entry.outcome {
        Outcome::Typed => {}
        Outcome::FocusLost => about.push(gettextrs::gettext("Not all typed: the field lost focus")),
        Outcome::Cancelled => about.push(gettextrs::gettext("Cancelled")),
    }
    // A cancelled dictation may have typed nothing: show what was heard.
    let text = if entry.typed.is_empty() {
        &entry.heard
    } else {
        &entry.typed
    };
    let row = adw::ExpanderRow::builder()
        .title(text)
        .subtitle(about.join(" · "))
        .title_lines(2)
        .use_markup(false)
        .build();
    // The final text, against what was heard when that differs; the one
    // copy of it is the button below, not the header.
    let heard = (!entry.heard.is_empty()).then_some(entry.heard.as_str());
    row.add_row(&marked_row(&gettextrs::gettext("Text"), heard, text, ""));
    let apart = heard.filter(|heard| heard != text);
    // Onto a second line where a narrow window has no room for them all.
    let copies = crate::ui::ChipFlow::default();
    copies.set_margin_top(6);
    copies.set_margin_bottom(6);
    copies.set_margin_start(12);
    copies.set_margin_end(12);
    copies.append(&copy_button(ui, text, &gettextrs::gettext("Copy Text")));
    if let Some(heard) = apart {
        copies.append(&copy_button(ui, heard, &gettextrs::gettext("Copy Heard")));
    }
    let recording =
        myna_control::ports::history_path().and_then(|path| history::audio_path(&path, entry));
    if let Some(recording) = recording.filter(|path| path.exists()) {
        for button in recording_buttons(ui, &recording) {
            copies.append(&button);
        }
    }
    row.add_row(
        &gtk::ListBoxRow::builder()
            .child(&copies)
            .activatable(false)
            .selectable(false)
            .build(),
    );
    for step in &entry.steps {
        // TRANSLATORS: {model} answered a processing step in {ms} milliseconds.
        let done = gettextrs::gettext("{model}, {ms} ms");
        let mut what = done
            .replace("{model}", &myna_control::addons::model_label(&step.model))
            .replace("{ms}", &step.ms.to_string());
        let used = step.skipped.is_none() || step.used > 0;
        if step.skipped.is_some() {
            let not = if used {
                gettextrs::gettext("not used for some of it")
            } else {
                gettextrs::gettext("not used")
            };
            what = format!("{what} · {not}");
        }
        // A record from before steps kept their text cannot say.
        let known = used && !(step.input.is_empty() && step.output.is_empty());
        let line = if known {
            step_row(
                &world.label(&step.task),
                &step.input,
                &step.output,
                &step.fired,
                &what,
            )
        } else {
            marked_row(&world.label(&step.task), None, "", &what)
        };
        row.add_row(&line);
    }
    row
}

/// How long the record keeps a dictation: a count and a unit, applied as
/// they change, and only while the record is kept.
fn keep_for(settings: &gio::Settings) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Keep For"))
        .build();
    let count = gtk::SpinButton::with_range(1.0, 1000.0, 1.0);
    count.set_valign(gtk::Align::Center);
    count.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "How many",
    ))]);
    settings.bind(history::KEY_KEEP, &count, "value").build();
    let names = [
        gettextrs::gettext("Minutes"),
        gettextrs::gettext("Days"),
        gettextrs::gettext("Weeks"),
        gettextrs::gettext("Months"),
        gettextrs::gettext("Years"),
    ];
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let unit = gtk::DropDown::from_strings(&names);
    unit.set_valign(gtk::Align::Center);
    unit.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Unit",
    ))]);
    let stored = settings.string(history::KEY_KEEP_UNIT);
    let at = history::UNITS
        .iter()
        .position(|u| *u == stored.as_str())
        .unwrap_or(1);
    unit.set_selected(u32::try_from(at).unwrap_or(1));
    unit.connect_selected_notify({
        let settings = settings.clone();
        move |unit| {
            if let Some(name) = usize::try_from(unit.selected())
                .ok()
                .and_then(|i| history::UNITS.get(i))
            {
                drop(settings.set_string(history::KEY_KEEP_UNIT, name));
            }
        }
    });
    row.add_suffix(&count);
    row.add_suffix(&unit);
    settings
        .bind(history::KEY_PROCESSING_HISTORY, &row, "sensitive")
        .get_only()
        .build();
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use myna_graphs::graphs::Graphs;
    use myna_settings::history::Step;

    fn built(entry: &Entry) -> adw::ExpanderRow {
        let (ui, _page) = installed(&Graphs::shipped());
        entry_row(&ui, entry, &ui.world())
    }

    fn widgets(row: &adw::ExpanderRow) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        all(row.upcast_ref(), &mut out);
        out
    }

    fn bodies(row: &adw::ExpanderRow) -> Vec<gtk::Label> {
        widgets(row)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .filter(|l| l.widget_name() == "body")
            .collect()
    }

    fn named(row: &adw::ExpanderRow) -> Vec<String> {
        widgets(row)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .filter_map(|b| b.child()?.downcast::<adw::ButtonContent>().ok())
            .map(|c| c.label().to_string())
            .collect()
    }

    fn tags(row: &adw::ExpanderRow) -> usize {
        widgets(row)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .filter(|l| l.widget_name() == "no-changes")
            .count()
    }

    fn fired_labels(row: &adw::ExpanderRow) -> Vec<String> {
        widgets(row)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .filter(|l| l.widget_name() == "fired-commands")
            .map(|l| l.label().to_string())
            .collect()
    }

    fn dictation() -> Entry {
        Entry {
            heard: "so bad. sorry, scratch that. so good".into(),
            typed: "so bad. so good".into(),
            ..Entry::default()
        }
    }

    /// The model that heard a dictation is named in its subtitle, with the
    /// engine the setup asked for; an older record names none.
    #[test]
    fn a_dictation_names_the_model_that_heard_it() {
        crate::ui::on_gtk_thread(|| {
            let named = |model: &str, engine: &str| {
                built(&Entry {
                    model: model.into(),
                    engine: engine.into(),
                    ..dictation()
                })
                .subtitle()
                .to_string()
            };
            assert!(named("myna-parakeet", "").ends_with("Parakeet"));
            assert!(named("myna-whisper", "cpu").ends_with("Whisper (CPU)"));
            assert!(!named("", "").contains("Parakeet"));
        });
    }

    #[test]
    fn a_changed_dictation_is_one_marked_block_with_two_copies() {
        crate::ui::on_gtk_thread(|| {
            let row = built(&dictation());
            let blocks = bodies(&row);
            assert_eq!(blocks.len(), 1, "no second block for what was heard");
            assert!(blocks[0].label().contains("<s><span"));
            assert_eq!(blocks[0].text(), "so bad. sorry, scratch that. so good");
            assert_eq!(tags(&row), 0);
            assert_eq!(named(&row), ["Copy Text", "Copy Heard"]);
        });
    }

    #[test]
    fn a_recording_can_be_played_or_its_path_copied_whole() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) = installed(&Graphs::shipped());
            let path = std::path::Path::new("/home/u/.config/myna/history-audio/17.wav");
            let [_play, copy] = recording_buttons(&ui, path);
            copy.emit_clicked();
            // What the button offered, read before the main loop runs: a
            // read waits on the loop, which lets the compositor's late word
            // on an earlier test's selection make the clipboard remote, and
            // then fails ("No compatible transfer format found", CI
            // 2026-12-17). The claim is local until events are dispatched.
            let held = copy
                .clipboard()
                .content()
                .and_then(|offer| offer.value(glib::Type::STRING).ok())
                .and_then(|value| value.get::<String>().ok());
            assert_eq!(held.as_deref(), path.to_str());
        });
    }

    #[test]
    fn an_unchanged_dictation_is_one_block_saying_no_changes() {
        crate::ui::on_gtk_thread(|| {
            let row = built(&Entry {
                heard: "Hello there.".into(),
                typed: "Hello there.".into(),
                ..Entry::default()
            });
            let blocks = bodies(&row);
            assert_eq!(blocks.len(), 1);
            assert!(!blocks[0].label().contains("<s>"));
            assert_eq!(tags(&row), 1);
            assert_eq!(
                named(&row),
                ["Copy Text"],
                "the header has no copy of its own"
            );
        });
    }

    #[test]
    fn a_step_shows_what_it_changed_or_that_it_changed_nothing() {
        crate::ui::on_gtk_thread(|| {
            let step = |input: &str, output: &str| Step {
                task: "text.cleanup".into(),
                model: "m".into(),
                ms: 3,
                input: input.into(),
                output: output.into(),
                ..Step::default()
            };
            let row = built(&Entry {
                heard: "um hi".into(),
                typed: "Hi.".into(),
                steps: vec![step("um hi", "Hi."), step("Hi.", "Hi.")],
                ..Entry::default()
            });
            let blocks = bodies(&row);
            assert_eq!(
                blocks.len(),
                2,
                "the text and the step that changed it; the other says so without a copy"
            );
            let changed = blocks[1].label();
            assert!(
                changed.contains("<s>") && changed.contains("<u>"),
                "{changed}"
            );
            assert_eq!(tags(&row), 1, "only the step that changed nothing");
        });
    }

    /// A step whose answer was used for only some pieces shows what it
    /// changed and says the rest was not used; one never used shows no text.
    #[test]
    fn a_step_used_for_some_pieces_shows_its_change_and_says_so() {
        crate::ui::on_gtk_thread(|| {
            let step = |used| Step {
                task: "text.cleanup".into(),
                model: "m".into(),
                ms: 3,
                skipped: Some("TooLong".into()),
                input: "um hi there".into(),
                output: if used == 0 {
                    "um hi there"
                } else {
                    "Hi. there"
                }
                .into(),
                pieces: 2,
                used,
                ..Step::default()
            };
            let footers = |used| {
                let row = built(&Entry {
                    heard: "um hi there".into(),
                    typed: "Hi. there".into(),
                    steps: vec![step(used)],
                    ..Entry::default()
                });
                let labels: Vec<String> = widgets(&row)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Label>().ok())
                    .map(|l| l.label().to_string())
                    .collect();
                (bodies(&row).len(), labels)
            };
            let (shown, labels) = footers(1);
            assert_eq!(shown, 2, "the text and the step's change");
            assert!(
                labels.contains(&"m, 3 ms \u{b7} not used for some of it".to_owned()),
                "{labels:?}"
            );
            let (shown, labels) = footers(0);
            assert_eq!(shown, 1, "no text for a step never used");
            assert!(
                labels.contains(&"m, 3 ms \u{b7} not used".to_owned()),
                "{labels:?}"
            );
        });
    }

    #[test]
    fn a_step_of_an_older_record_claims_nothing() {
        crate::ui::on_gtk_thread(|| {
            let row = built(&Entry {
                heard: "um hi".into(),
                typed: "Hi.".into(),
                steps: vec![Step {
                    task: "text.cleanup".into(),
                    model: "m".into(),
                    ..Step::default()
                }],
                ..Entry::default()
            });
            assert_eq!(tags(&row), 0);
            assert_eq!(bodies(&row).len(), 1, "no text for the step");
        });
    }

    #[test]
    fn a_step_footer_names_its_model_by_label_and_an_unknown_one_by_id() {
        crate::ui::on_gtk_thread(|| {
            let footers = |model: &str| {
                let row = built(&Entry {
                    heard: "um hi".into(),
                    typed: "Hi.".into(),
                    steps: vec![Step {
                        task: "text.cleanup".into(),
                        model: model.into(),
                        ms: 3,
                        input: "um hi".into(),
                        output: "Hi.".into(),
                        ..Step::default()
                    }],
                    ..Entry::default()
                });
                widgets(&row)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Label>().ok())
                    .map(|l| l.label().to_string())
                    .collect::<Vec<_>>()
            };
            assert!(footers("myna-disfluency-en").contains(
                &"Filler word tagger (English) \u{b7} myna-disfluency-en, 3 ms".to_owned()
            ));
            assert!(footers("myna-cleanup-en").contains(&"myna-cleanup-en, 3 ms".to_owned()));
        });
    }

    #[test]
    fn text_in_a_right_to_left_script_aligns_to_its_own_side() {
        crate::ui::on_gtk_thread(|| {
            let side = |text: &str| {
                let row = built(&Entry {
                    heard: text.into(),
                    typed: text.into(),
                    ..Entry::default()
                });
                bodies(&row)[0].xalign()
            };
            assert_eq!(side("سلام دنیا، این یک آزمایش است."), 1.0);
            assert_eq!(side("مرحبا بالعالم"), 1.0);
            assert_eq!(side("hello world"), 0.0);
            assert_eq!(side("1. مرحبا"), 1.0);
        });
    }

    #[test]
    fn a_step_that_fired_commands_names_them_beside_its_diff_and_a_plain_step_adds_nothing() {
        crate::ui::on_gtk_thread(|| {
            let fired_entry = Entry {
                heard: "Hi, new paragraph. Bye.".into(),
                typed: "Hi\n\nBye.".into(),
                steps: vec![Step {
                    task: "text.punctuation".into(),
                    model: "m".into(),
                    ms: 2,
                    input: "Hi, new paragraph. Bye.".into(),
                    output: "Hi\n\nBye.".into(),
                    fired: vec!["new paragraph".into()],
                    ..Step::default()
                }],
                ..Entry::default()
            };
            let fired_row = built(&fired_entry);
            assert_eq!(fired_labels(&fired_row), ["Command: new paragraph"]);
            let step_rows: Vec<gtk::ListBoxRow> = widgets(&fired_row)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::ListBoxRow>().ok())
                .collect();
            let last_step = step_rows.last().unwrap();
            assert!(gtk::test_accessible_has_property(
                last_step,
                gtk::AccessibleProperty::Description
            ));
            assert!(!gtk::test_accessible_has_relation(
                last_step,
                gtk::AccessibleRelation::DescribedBy
            ));

            let plain_entry = Entry {
                heard: "um hi".into(),
                typed: "Hi.".into(),
                steps: vec![Step {
                    task: "text.cleanup".into(),
                    model: "m".into(),
                    ms: 2,
                    input: "um hi".into(),
                    output: "Hi.".into(),
                    ..Step::default()
                }],
                ..Entry::default()
            };
            let plain_row = built(&plain_entry);
            assert_eq!(fired_labels(&plain_row), <[String; 0]>::default());
        });
    }
}
