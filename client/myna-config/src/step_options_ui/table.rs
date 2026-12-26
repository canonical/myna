//! Schema-driven table rows, cells and shared narrow-layout columns.

use super::StepSettings;
use super::command_output::OutputCell;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_control::step_options::{
    self as model, Change, GroupView, Row, TableBody, TableEdit, TableRowView,
};
use myna_graphs::step_options::Kind;
use myna_graphs::table_diff::State;
use std::cell::RefCell;
use std::rc::Rc;

impl StepSettings {
    pub(super) fn table_row(self: &Rc<Self>, row: &Row, table: &TableBody) -> gtk::Widget {
        let expander = adw::ExpanderRow::builder()
            .title(myna_control::markup::escape_markup(&row.title))
            .subtitle(myna_control::markup::escape_markup(&format!(
                "{} \u{b7} {}",
                myna_control::step_view::tongue_name(&table.language),
                table.rows.len()
            )))
            .expanded(true)
            .build();
        expander.add_suffix(&self.marks(row));
        let grid = Grid::new(table.columns.len());
        let mut rows = Vec::new();
        let heads: Rc<RefCell<Vec<(String, gtk::Widget)>>> = Rc::default();
        if table.searchable() {
            let filter = gtk::SearchEntry::builder()
                .placeholder_text(gettextrs::gettext("Filter"))
                .hexpand(true)
                .build();
            filter.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
                "Filter",
            ))]);
            let filter_row = adw::PreferencesRow::new();
            filter_row.set_child(Some(&filter));
            filter_row.set_activatable(false);
            expander.add_row(&filter_row);
            let shown: Rc<RefCell<Vec<(TableRowView, gtk::Widget)>>> = Rc::default();
            filter.connect_search_changed({
                let (shown, heads) = (Rc::clone(&shown), Rc::clone(&heads));
                move |filter| {
                    let query = filter.text();
                    for (view, widget) in shown.borrow().iter() {
                        widget.set_visible(view.matches(&query));
                    }
                    for (group, widget) in heads.borrow().iter() {
                        let any = shown
                            .borrow()
                            .iter()
                            .any(|(v, _)| v.group == *group && v.matches(&query));
                        widget.set_visible(any);
                    }
                }
            });
            rows = vec![shown];
        }
        expander.add_row(&Self::header_line(table, &grid));
        let mut under: Option<&str> = None;
        for view in &table.rows {
            if under != Some(view.group.as_str()) {
                under = Some(view.group.as_str());
                if let Some(group) = table.groups.iter().find(|g| g.name == view.group) {
                    let head = Self::group_head(&row.key, group);
                    expander.add_row(&head);
                    heads.borrow_mut().push((group.name.clone(), head));
                }
            }
            let widget = self.table_line(&row.key, table, view, &grid);
            let off = table.groups.iter().any(|g| g.name == view.group && !g.on);
            widget.set_opacity(if off { 0.55 } else { 1.0 });
            expander.add_row(&widget);
            if let Some(shown) = rows.first() {
                shown.borrow_mut().push((view.clone(), widget));
            }
        }
        let add = adw::ActionRow::builder()
            .title(myna_control::markup::escape_markup(&table.add_label))
            .activatable(true)
            .build();
        add.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        add.set_widget_name(&format!("opt-{}-add", row.key));
        add.connect_activated({
            let (this, key, expander) =
                (Rc::downgrade(self), row.key.clone(), expander.downgrade());
            let (table, grid) = (table.clone(), grid.clone());
            move |add| {
                let (Some(this), Some(expander)) = (this.upgrade(), expander.upgrade()) else {
                    return;
                };
                add.set_visible(false);
                let (draft, first) = this.draft_line(&key, &table, &grid);
                expander.add_row(&draft);
                // Only now on the page, where it can take focus.
                if let Some(first) = first {
                    first.grab_focus();
                }
            }
        });
        expander.add_row(&add);
        quiet_stops(expander.upcast_ref());
        expander.upcast()
    }

    /// The heading above a group's rows: its name, and in words when the
    /// step is not listening for it.
    pub(super) fn group_head(key: &str, group: &GroupView) -> gtk::Widget {
        let line = gtk::Box::builder().spacing(8).build();
        let name = gtk::Label::builder()
            .label(&group.label)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        line.append(&name);
        let mut spoken = group.label.clone();
        if !group.on {
            // TRANSLATORS: beside a group of commands the step does not
            // listen for; they stay listed so they can be found and edited.
            let off = gettextrs::gettext("Off");
            let note = gtk::Label::builder()
                .label(&off)
                .css_classes(["dim-label", "caption"])
                .build();
            line.append(&note);
            spoken = format!("{spoken}, {off}");
        }
        line.set_margin_top(10);
        line.set_margin_bottom(2);
        line.set_margin_start(12);
        line.set_margin_end(12);
        let row = adw::PreferencesRow::new();
        row.set_activatable(false);
        row.set_focusable(false);
        row.set_title(&spoken);
        row.set_widget_name(&format!("opt-{key}-group-{}", group.name));
        row.set_child(Some(&line));
        row.upcast()
    }

    /// The column names above a table's rows, so an empty table still says
    /// what a row holds. It shares the rows' widths.
    pub(super) fn header_line(table: &TableBody, grid: &Grid) -> gtk::Widget {
        let labels: Vec<gtk::Widget> = table
            .columns
            .iter()
            .enumerate()
            .map(|(at, column)| {
                let label = gtk::Label::builder()
                    .label(&column.label)
                    .xalign(0.0)
                    .halign(gtk::Align::Start)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::Word)
                    .hexpand(at == 0 || column.command_output)
                    .css_classes(["dim-label", "caption-heading"])
                    .build();
                label.upcast()
            })
            .collect();
        let menu = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let line = grid.line(&labels, menu.upcast_ref());
        line.set_margin_top(6);
        line.set_margin_bottom(2);
        line.set_margin_start(12);
        line.set_margin_end(12);
        let row = adw::PreferencesRow::new();
        row.set_activatable(false);
        row.set_focusable(false);
        row.set_child(Some(&line));
        row.upcast()
    }

    /// A cell widget for each column of a row, `changed` called when the
    /// user has finished with one.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "clones Rc callback into focus and change signal handlers"
    )]
    pub(super) fn cells(
        self: &Rc<Self>,
        table: &TableBody,
        cells: &[String],
        key: &str,
        slug: &str,
        changed: Rc<dyn Fn()>,
    ) -> Vec<Cell> {
        let mut made = Vec::new();
        let left = self.once_focus_moved(Rc::clone(&changed));
        // The phrase column is as wide as its longest phrase, to a limit.
        let longest = table.rows.iter().map(|r| r.key.chars().count()).max();
        let phrase_width = i32::try_from(longest.unwrap_or(0).clamp(6, 24)).unwrap_or(6);
        for (at, column) in table.columns.iter().enumerate() {
            let text = cells.get(at).cloned().unwrap_or_default();
            let name = format!("opt-{key}-{slug}-{}", column.key);
            let cell = match column.kind {
                Kind::Choice => {
                    let labels: Vec<&str> =
                        column.choices.iter().map(|(_, l)| l.as_str()).collect();
                    let pick = gtk::DropDown::from_strings(&labels);
                    let chosen = column.choices.iter().position(|(v, _)| *v == text);
                    pick.set_selected(u32::try_from(chosen.unwrap_or(0)).unwrap_or(0));
                    pick.set_valign(gtk::Align::Center);
                    pick.connect_selected_notify({
                        let changed = Rc::clone(&changed);
                        move |_| changed()
                    });
                    let values = column.choices.iter().map(|(v, _)| v.clone()).collect();
                    Cell::Pick(pick, values)
                }
                Kind::Boolean => {
                    let check = gtk::CheckButton::new();
                    check.set_active(text == "true");
                    check.set_valign(gtk::Align::Center);
                    check.set_halign(gtk::Align::Start);
                    check.connect_toggled({
                        let changed = Rc::clone(&changed);
                        move |_| changed()
                    });
                    Cell::Check(check)
                }
                Kind::Set
                | Kind::String
                | Kind::Text
                | Kind::Number
                | Kind::Url
                | Kind::Secret
                | Kind::Table
                | Kind::Group
                | Kind::Custom
                | Kind::Unknown
                    if column.command_output =>
                {
                    Cell::Output(OutputCell::new(
                        &text,
                        &column.label,
                        &name,
                        Rc::clone(&changed),
                        Rc::clone(&left),
                    ))
                }
                Kind::Set
                | Kind::String
                | Kind::Text
                | Kind::Number
                | Kind::Url
                | Kind::Secret
                | Kind::Table
                | Kind::Group
                | Kind::Custom
                | Kind::Unknown => {
                    let entry = gtk::Entry::builder()
                        .text(&text)
                        .width_chars(if at == 0 { phrase_width } else { 6 })
                        .hexpand(at == 0)
                        .build();
                    entry.set_placeholder_text(Some(&column.label));
                    entry.connect_activate({
                        let changed = Rc::clone(&changed);
                        move |_| changed()
                    });
                    let focus = gtk::EventControllerFocus::new();
                    focus.connect_leave({
                        let left = Rc::clone(&left);
                        move |_| left()
                    });
                    entry.add_controller(focus);
                    Cell::Entry(entry)
                }
            };
            let widget = cell.widget();
            widget.set_widget_name(&name);
            widget.update_property(&[gtk::accessible::Property::Label(&column.label)]);
            name_inside(&widget, &column.label);
            made.push(cell);
        }
        made
    }

    pub(super) fn table_line(
        self: &Rc<Self>,
        key: &str,
        table: &TableBody,
        view: &TableRowView,
        grid: &Grid,
    ) -> gtk::Widget {
        let line = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let slug = view.key.replace(' ', "_");
        let state = view.state_text();
        let list_row = adw::PreferencesRow::new();
        list_row.set_activatable(false);
        list_row.set_title(&view.key);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        line.set_margin_start(12);
        line.set_margin_end(12);
        if view.state == State::Removed {
            return self.removed_line(key, view, &slug, &line, &list_row);
        }
        let error = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["error", "caption"])
            .visible(false)
            .build();
        let shown: Rc<RefCell<Vec<Cell>>> = Rc::default();
        let commit: Rc<dyn Fn()> = {
            let (this, key, was, table) = (
                Rc::downgrade(self),
                key.to_owned(),
                view.clone(),
                table.clone(),
            );
            let (shown, error) = (Rc::clone(&shown), error.clone());
            Rc::new(move || {
                let Some(this) = this.upgrade() else { return };
                let now: Vec<String> = shown.borrow().iter().map(Cell::value).collect();
                if now == was.cells {
                    return;
                }
                let Some((first_cell, rest)) = now.split_first() else {
                    return;
                };
                let edit = TableEdit::Set {
                    was: was.key.clone(),
                    key: first_cell.clone(),
                    value: table.value(rest),
                };
                if let Err(why) = this.change(Change::Table {
                    key: key.clone(),
                    edit,
                }) {
                    error.set_label(&model::invalid_text(&why));
                    error.set_visible(true);
                    if let Some(first) = shown.borrow().first() {
                        crate::ui::mark_invalid(&first.widget(), true);
                    }
                }
            })
        };
        *shown.borrow_mut() = self.cells(table, &view.cells, key, &slug, commit);
        let menu = self.line_menu(key, view, &slug);
        let mut widgets: Vec<gtk::Widget> = shown.borrow().iter().map(Cell::widget).collect();
        if !state.is_empty() {
            let mark = gtk::Label::builder()
                .label(&state)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build();
            if let Some(first_widget) = widgets.first_mut() {
                let first = gtk::Box::new(gtk::Orientation::Vertical, 2);
                first.set_hexpand(true);
                first.append(first_widget);
                first.append(&mark);
                *first_widget = first.upcast();
            }
        }
        line.append(&grid.line(&widgets, menu.upcast_ref()));
        line.append(&error);
        list_row.set_child(Some(&line));
        list_row.upcast()
    }

    fn removed_line(
        self: &Rc<Self>,
        key: &str,
        view: &TableRowView,
        slug: &str,
        line: &gtk::Box,
        list_row: &adw::PreferencesRow,
    ) -> gtk::Widget {
        let top = gtk::Box::builder().spacing(8).build();
        let label = gtk::Label::builder()
            .label(format!(
                "<s>{}</s>",
                myna_control::markup::escape_markup(&view.key)
            ))
            .use_markup(true)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["dim-label"])
            .build();
        let restore = gtk::Button::with_label(&gettextrs::gettext("Restore"));
        restore.add_css_class("flat");
        restore.set_widget_name(&format!("opt-{key}-{slug}-restore"));
        // TRANSLATORS: a button's name; {row} is the words a row says.
        let name = gettextrs::gettext("Restore {row}").replace("{row}", &view.key);
        crate::processing_ui::name_button(&restore, &name);
        restore.connect_clicked({
            let (this, key, row) = (Rc::downgrade(self), key.to_owned(), view.key.clone());
            move |_| {
                if let Some(this) = this.upgrade() {
                    let edit = TableEdit::Restore(row.clone());
                    drop(this.change(Change::Table {
                        key: key.clone(),
                        edit,
                    }));
                }
            }
        });
        top.append(&label);
        top.append(&restore);
        line.append(&top);
        list_row.set_child(Some(line));
        list_row.clone().upcast()
    }

    pub(super) fn line_menu(
        self: &Rc<Self>,
        key: &str,
        view: &TableRowView,
        slug: &str,
    ) -> gtk::MenuButton {
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let button = |label: String, edit: TableEdit, name: &str| {
            let item = gtk::Button::with_label(&label);
            item.add_css_class("flat");
            item.set_widget_name(&format!("opt-{key}-{slug}-{name}"));
            item.connect_clicked({
                let (this, key) = (Rc::downgrade(self), key.to_owned());
                move |item| {
                    if let Some(popover) = item.ancestor(gtk::Popover::static_type()) {
                        if let Ok(popover) = popover.downcast::<gtk::Popover>() {
                            popover.popdown();
                        }
                    }
                    if let Some(this) = this.upgrade() {
                        drop(this.change(Change::Table {
                            key: key.clone(),
                            edit: edit.clone(),
                        }));
                    }
                }
            });
            item
        };
        if matches!(view.state, State::Changed(_)) {
            menu.append(&button(
                gettextrs::gettext("Reset"),
                TableEdit::Reset(view.key.clone()),
                "reset",
            ));
        }
        menu.append(&button(
            gettextrs::gettext("Delete"),
            TableEdit::Delete(view.key.clone()),
            "delete",
        ));
        let popover = gtk::Popover::new();
        popover.set_child(Some(&menu));
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .popover(&popover)
            .valign(gtk::Align::Center)
            .build();
        more.add_css_class("flat");
        // TRANSLATORS: a menu button's name; {row} is the words a row says.
        let name = gettextrs::gettext("Actions for {row}").replace("{row}", &view.key);
        more.update_property(&[gtk::accessible::Property::Label(&name)]);
        more.set_widget_name(&format!("opt-{key}-{slug}-menu"));
        name_inside(more.upcast_ref(), &name);
        more
    }

    /// A blank row to type a new phrase into.
    /// The row, and the cell to type in first.
    pub(super) fn draft_line(
        self: &Rc<Self>,
        key: &str,
        table: &TableBody,
        grid: &Grid,
    ) -> (gtk::Widget, Option<gtk::Widget>) {
        let blank: Vec<String> = table.columns.iter().map(|c| c.default.clone()).collect();
        let error = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["error", "caption"])
            .visible(false)
            .build();
        let shown: Rc<RefCell<Vec<Cell>>> = Rc::default();
        let add = gtk::Button::with_label(&gettextrs::gettext("Add"));
        add.add_css_class("suggested-action");
        add.set_widget_name(&format!("opt-{key}-new-add"));
        let commit: Rc<dyn Fn()> = {
            let (this, key, table) = (Rc::downgrade(self), key.to_owned(), table.clone());
            let (shown, error) = (Rc::clone(&shown), error.clone());
            Rc::new(move || {
                let Some(this) = this.upgrade() else { return };
                let now: Vec<String> = shown.borrow().iter().map(Cell::value).collect();
                let Some((first_cell, rest)) = now.split_first() else {
                    return;
                };
                let edit = TableEdit::Add {
                    key: first_cell.clone(),
                    value: table.value(rest),
                };
                if let Err(why) = this.change(Change::Table {
                    key: key.clone(),
                    edit,
                }) {
                    error.set_label(&model::invalid_text(&why));
                    error.set_visible(true);
                    if let Some(first) = shown.borrow().first() {
                        crate::ui::mark_invalid(&first.widget(), true);
                    }
                }
            })
        };
        // Only the Add button and Enter in the phrase finish a new row; a
        // choice or a check on the way must not add it half done.
        let nothing: Rc<dyn Fn()> = Rc::new(|| {});
        *shown.borrow_mut() = self.cells(table, &blank, key, "new", nothing);
        if let Some(Cell::Entry(first)) = shown.borrow().first() {
            first.connect_activate({
                let commit = Rc::clone(&commit);
                move |_| commit()
            });
        }
        add.connect_clicked({
            let commit = Rc::clone(&commit);
            move |_| commit()
        });
        add.set_halign(gtk::Align::End);
        add.set_hexpand(true);
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        end.append(&add);
        let widgets: Vec<gtk::Widget> = shown.borrow().iter().map(Cell::widget).collect();
        let top = grid.line(&widgets, end.upcast_ref());
        let line = gtk::Box::new(gtk::Orientation::Vertical, 4);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        line.set_margin_start(12);
        line.set_margin_end(12);
        line.append(&top);
        line.append(&error);
        let row = adw::PreferencesRow::new();
        row.set_activatable(false);
        row.set_child(Some(&line));
        let first = shown.borrow().first().map(Cell::widget);
        (row.upcast(), first)
    }
}

/// Give the focusable parts a composite widget draws (a drop-down's or a
/// menu button's own button, an entry's text) the widget's name: they
/// take the focus, and are otherwise nameless.
fn name_inside(widget: &gtk::Widget, name: &str) {
    let mut child = widget.first_child();
    while let Some(at) = child {
        if at.is::<gtk::Popover>() {
            child = at.next_sibling();
            continue;
        }
        if at.is::<gtk::ToggleButton>() || at.is::<gtk::Text>() {
            at.update_property(&[gtk::accessible::Property::Label(name)]);
        }
        name_inside(&at, name);
        child = at.next_sibling();
    }
}

/// Whether `widget` is one of a table's cell stops: what a person types in,
/// picks from or presses in a row.
fn is_cell_stop(widget: &gtk::Widget) -> bool {
    let kind = widget.is::<gtk::Text>()
        || widget.is::<gtk::ToggleButton>()
        || widget.is::<gtk::CheckButton>()
        || widget.is::<gtk::Button>();
    kind && widget.is_focusable()
        && widget.is_visible()
        && widget.is_child_visible()
        && widget.is_sensitive()
}

/// Every cell stop under `root`, in reading order, popovers left out.
pub(super) fn cell_stops(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    let mut child = root.first_child();
    while let Some(at) = child {
        if !at.is::<gtk::Popover>() && !at.is::<adw::ActionRow>() {
            if is_cell_stop(&at) && at.ancestor(adw::PreferencesRow::static_type()).is_some() {
                out.push(at.clone());
            }
            cell_stops(&at, out);
        }
        child = at.next_sibling();
    }
}

/// A table is one list for the keyboard: its wrappers take no focus, Tab
/// goes past its cells in one press, and the arrows step through them.
fn quiet_stops(expander: &gtk::Widget) {
    let mut stack = vec![expander.clone()];
    while let Some(at) = stack.pop() {
        if at.is::<gtk::ListBox>()
            || at.is::<gtk::FlowBox>()
            || at.is::<gtk::FlowBoxChild>()
            || (at.is::<adw::PreferencesRow>() && !at.is::<adw::ActionRow>())
        {
            at.set_focusable(false);
        }
        let mut child = at.first_child();
        while let Some(c) = child {
            stack.push(c.clone());
            child = c.next_sibling();
        }
    }
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let expander = expander.downgrade();
        move |_, key, _, state| match expander.upgrade() {
            Some(expander) => table_key(
                &expander,
                key,
                state.contains(gtk::gdk::ModifierType::SHIFT_MASK),
            ),
            None => gtk::glib::Propagation::Proceed,
        }
    });
    expander.add_controller(keys);
}

/// The first focusable widget under `root` that `want` accepts.
fn find_stop(root: &gtk::Widget, want: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    let mut child = root.first_child();
    while let Some(at) = child {
        if at.is_focusable() && at.is_visible() && want(&at) {
            return Some(at);
        }
        if let Some(found) = find_stop(&at, want) {
            return Some(found);
        }
        child = at.next_sibling();
    }
    None
}

/// Every place Tab stops in a window, in reading order.
fn window_stops(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    let mut child = root.first_child();
    while let Some(at) = child {
        if !at.is::<gtk::Popover>() {
            let kind = at.is::<gtk::Text>()
                || at.is::<gtk::Button>()
                || at.is::<gtk::ToggleButton>()
                || at.is::<gtk::CheckButton>()
                || at.is::<gtk::Switch>()
                || at.is::<adw::ActionRow>();
            if kind && at.is_focusable() && at.is_mapped() && at.is_sensitive() {
                out.push(at.clone());
            }
            window_stops(&at, out);
        }
        child = at.next_sibling();
    }
}

/// The stop after (or before) everything in `table`.
fn outside_stop(table: &gtk::Widget, back: bool) -> Option<gtk::Widget> {
    let root: gtk::Widget = table.root()?.upcast();
    let mut all = Vec::new();
    window_stops(&root, &mut all);
    let inside = |w: &gtk::Widget| w == table || w.is_ancestor(table);
    if back {
        let first = all.iter().position(inside)?;
        all.get(..first)?.last().cloned()
    } else {
        let last = all.iter().rposition(inside)?;
        all.get(last.checked_add(1)?..)?.first().cloned()
    }
}

/// A key pressed while focus is in the table. Its header, Reset button and
/// Add row are the stops Tab visits; the cells in between are reached by
/// the arrows, which step through them from the header.
pub(super) fn table_key(
    expander: &gtk::Widget,
    key: gtk::gdk::Key,
    shift: bool,
) -> gtk::glib::Propagation {
    use gtk::gdk::Key;
    use gtk::glib::Propagation::{Proceed, Stop};
    let Some(focus) = expander.root().and_then(|r| r.focus()) else {
        return Proceed;
    };
    let name = expander.widget_name();
    let add = find_stop(expander, &|w| w.widget_name() == format!("{name}-add"));
    let reset = find_stop(expander, &|w| w.widget_name() == format!("{name}-reset"));
    let head = find_stop(expander, &|w| {
        w.is::<adw::ActionRow>() && w.widget_name() != format!("{name}-add")
    });
    let ring: Vec<gtk::Widget> = [head.clone(), reset, add.clone()]
        .into_iter()
        .flatten()
        .collect();
    let mut cells = Vec::new();
    cell_stops(expander, &mut cells);
    let in_cells = cells
        .iter()
        .position(|s| focus == *s || focus.is_ancestor(s));
    let in_ring = ring.iter().position(|s| focus == *s);
    let go = |target: Option<gtk::Widget>| match target {
        Some(target) if target.grab_focus() => Stop,
        _ => Proceed,
    };
    match key {
        Key::Tab | Key::ISO_Left_Tab => {
            let back = shift || key == Key::ISO_Left_Tab;
            let before_add = || ring.iter().rfind(|w| Some(*w) != add.as_ref()).cloned();
            match (in_cells, in_ring, back) {
                (Some(_), _, false) => go(add.clone().or_else(|| outside_stop(expander, false))),
                (Some(_), _, true) => go(before_add()),
                (None, Some(i), false) => go(ring
                    .get(i.saturating_add(1))
                    .cloned()
                    .or_else(|| outside_stop(expander, false))),
                (None, Some(i), true) => go(i
                    .checked_sub(1)
                    .and_then(|i| ring.get(i).cloned())
                    .or_else(|| outside_stop(expander, true))),
                (None, None, _) => Proceed,
            }
        }
        Key::Down | Key::Up => {
            let down = key == Key::Down;
            match (in_cells, in_ring) {
                (Some(at), _) => {
                    let next = if down {
                        at.checked_add(1)
                    } else {
                        at.checked_sub(1)
                    };
                    go(next
                        .and_then(|n| cells.get(n).cloned())
                        .or_else(|| if down { None } else { head.clone() }))
                }
                (None, Some(_)) if down && add.as_ref() != Some(&focus) => {
                    go(cells.first().cloned())
                }
                _ => Proceed,
            }
        }
        _ => Proceed,
    }
}

/// One cell of a table row, as the column's type draws it.
pub(super) enum Cell {
    Entry(gtk::Entry),
    Pick(gtk::DropDown, Vec<String>),
    Check(gtk::CheckButton),
    Output(OutputCell),
}

impl Cell {
    pub(super) fn widget(&self) -> gtk::Widget {
        match self {
            Cell::Entry(w) => w.clone().upcast(),
            Cell::Pick(w, _) => w.clone().upcast(),
            Cell::Check(w) => w.clone().upcast(),
            Cell::Output(o) => o.root.clone().upcast(),
        }
    }

    pub(super) fn value(&self) -> String {
        match self {
            Cell::Entry(w) => w.text().to_string(),
            Cell::Pick(w, values) => usize::try_from(w.selected())
                .ok()
                .and_then(|i| values.get(i))
                .cloned()
                .unwrap_or_default(),
            Cell::Check(w) => w.is_active().to_string(),
            Cell::Output(o) => o.value(),
        }
    }
}

/// The columns of a table, shared by its header and each of its rows so
/// every cell of a column is as wide as the widest.
#[derive(Clone)]
pub(super) struct Grid {
    columns: Vec<gtk::SizeGroup>,
    end: gtk::SizeGroup,
}

impl Grid {
    pub(super) fn new(columns: usize) -> Self {
        let group = || gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        Self {
            columns: (0..columns).map(|_| group()).collect(),
            end: group(),
        }
    }

    /// One line: `cells` in their columns, then `end`. A line puts all but
    /// the first cell below it when it is too narrow, as every line of the
    /// table does at the same width, so no phrase is cut short.
    pub(super) fn line(&self, cells: &[gtk::Widget], end: &gtk::Widget) -> gtk::FlowBox {
        let line = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .column_spacing(8)
            .row_spacing(2)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .focusable(false)
            .build();
        let rest = gtk::Box::builder().spacing(8).hexpand(true).build();
        for (at, cell) in cells.iter().enumerate() {
            if let Some(group) = self.columns.get(at) {
                group.add_widget(cell);
            }
            if at == 0 {
                let first = gtk::FlowBoxChild::builder()
                    .child(cell)
                    .focusable(false)
                    .build();
                line.append(&first);
            } else {
                rest.append(cell);
            }
        }
        self.end.add_widget(end);
        end.set_halign(gtk::Align::End);
        rest.append(end);
        let rest = gtk::FlowBoxChild::builder()
            .child(&rest)
            .focusable(false)
            .hexpand(true)
            .build();
        line.append(&rest);
        line
    }
}
