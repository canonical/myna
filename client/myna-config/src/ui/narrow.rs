//! Words stay whole in a narrow window: no label ellipsizes and none breaks
//! inside a word, whatever the text size.
//!
//! Libadwaita sets its own labels to ellipsize (group titles, the value of
//! a combo row, tab titles) or to wrap at any character (a row's title), and
//! so do many of ours. A label cannot be told otherwise from CSS, so a
//! window sweeps its labels and sets the two properties that keep a word
//! whole: no ellipsis, and wrapping at word boundaries. A label that
//! neither ellipsizes nor wraps is left as its owner made it.
//!
//! A sweep is never periodic. It runs once on the window, when the text
//! scale changes, and on a subtree when a container's children change
//! (`observe_children`): a page pushed, a popover filled, rows rebuilt. A
//! label whose text changes, a window that is resized or one that sits
//! idle costs nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk::{gio, glib, pango};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

static SWEEPS: AtomicU64 = AtomicU64::new(0);
static NANOS: AtomicU64 = AtomicU64::new(0);

/// How many sweeps have run, and their total time in nanoseconds.
pub fn sweep_stats() -> (u64, u64) {
    (
        SWEEPS.load(Ordering::Relaxed),
        NANOS.load(Ordering::Relaxed),
    )
}

thread_local! {
    static PENDING: RefCell<Vec<glib::WeakRef<gtk::Widget>>> = const { RefCell::new(Vec::new()) };
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
}

/// Keep every label under `window` whole, for as long as it lives.
pub fn install(window: &impl IsA<gtk::Widget>) {
    let window = window.as_ref();
    process(window);
    if let Some(settings) = gtk::Settings::default() {
        let window = window.downgrade();
        settings.connect_gtk_xft_dpi_notify(move |_| {
            if let Some(window) = window.upgrade() {
                process(&window);
            }
        });
    }
}

/// Sweep `root` and watch its containers for new children.
fn process(root: &gtk::Widget) {
    let start = std::time::Instant::now();
    visit(root);
    let nanos = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    SWEEPS.fetch_add(1, Ordering::Relaxed);
    NANOS.fetch_add(nanos, Ordering::Relaxed);
    if std::env::var_os("MYNA_NARROW_STATS").is_some() {
        myna_core::info_log!("narrow", "NARROWSWEEP {} us", nanos / 1000);
    }
}

fn schedule(widget: &gtk::Widget) {
    PENDING.with(|pending| pending.borrow_mut().push(widget.downgrade()));
    if !SCHEDULED.replace(true) {
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, || {
            SCHEDULED.set(false);
            WATCHED.with(|watched| {
                watched
                    .borrow_mut()
                    .retain(|_, (weak, _)| weak.upgrade().is_some());
            });
            let pending = PENDING.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
            for widget in pending.iter().filter_map(glib::WeakRef::upgrade) {
                process(&widget);
            }
            glib::ControlFlow::Break
        });
    }
}

type Watched = std::collections::HashMap<usize, (glib::WeakRef<gtk::Widget>, gio::ListModel)>;

thread_local! {
    /// The widgets heard from, each with the model that tells of its children.
    static WATCHED: RefCell<Watched> = RefCell::new(Watched::new());
}

/// Hear of `widget` gaining or losing children, once.
fn watch(widget: &gtk::Widget) {
    if widget.is::<gtk::Label>()
        || widget.is::<gtk::Image>()
        || widget.is::<gtk::Separator>()
        || widget.is::<gtk::Switch>()
        || widget.is::<gtk::Spinner>()
    {
        return;
    }
    let key = widget.as_ptr().addr();
    WATCHED.with(|watched| {
        let mut watched = watched.borrow_mut();
        if watched
            .get(&key)
            .is_some_and(|(weak, _)| weak.upgrade().as_ref() == Some(widget))
        {
            return;
        }
        let model = widget.observe_children();
        let weak = widget.downgrade();
        model.connect_items_changed(move |_, _, _, added| {
            if let Some(widget) = weak.upgrade().filter(|_| added > 0) {
                schedule(&widget);
            }
        });
        watched.insert(key, (widget.downgrade(), model));
    });
}

fn visit(root: &gtk::Widget) {
    watch(root);
    if let Some(label) = root.downcast_ref::<gtk::Label>() {
        keep_whole(label);
    } else if let Some(view) = root.downcast_ref::<gtk::TextView>()
        && matches!(
            view.wrap_mode(),
            gtk::WrapMode::Char | gtk::WrapMode::WordChar
        )
    {
        view.set_wrap_mode(gtk::WrapMode::Word);
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        visit(&widget);
        child = widget.next_sibling();
    }
}

/// The style class of text that is shown as written, a command to paste
/// in a settings dialog or a file's path: it may break anywhere once it outgrows the window.
/// Set on the label, or on the row whose subtitle it is.
pub const VERBATIM: &str = "verbatim";

/// Mark `widget` as holding verbatim text, or take the mark off, and sweep
/// it again, since a class change is not a change of children.
pub fn set_verbatim(widget: &impl IsA<gtk::Widget>, verbatim: bool) {
    let widget = widget.as_ref();
    if verbatim == widget.has_css_class(VERBATIM) {
        return;
    }
    if verbatim {
        widget.add_css_class(VERBATIM);
    } else {
        widget.remove_css_class(VERBATIM);
    }
    schedule(widget);
}

/// Whether `label` holds verbatim text.
pub fn is_verbatim(label: &gtk::Label) -> bool {
    label.has_css_class(VERBATIM)
        || std::iter::successors(label.parent(), WidgetExt::parent).any(|widget| {
            widget.has_css_class(VERBATIM)
                && (label.has_css_class("subtitle") || widget.is::<adw::Banner>())
        })
}

/// Whether `label` is the text of a button, which GTK never wraps.
fn in_button(label: &gtk::Label) -> bool {
    std::iter::successors(label.parent(), WidgetExt::parent)
        .any(|widget| widget.is::<gtk::Button>())
}

/// Whether `label` is in a header bar: its title.
fn in_title(label: &gtk::Label) -> bool {
    std::iter::successors(label.parent(), WidgetExt::parent)
        .any(|widget| widget.is::<adw::HeaderBar>())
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
    let in_button = in_button(label);
    if in_button && !label.wraps() {
        label.set_wrap(true);
    }
    // Wrap for want of room alone: by itself a wrapping label asks for its
    // folded shape, and stays folded where there is room to spare, as in a
    // button or a header bar's title.
    if (in_button || in_title(label)) && label.natural_wrap_mode() != gtk::NaturalWrapMode::None {
        label.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
    }
    if label.wraps() && label.wrap_mode() != pango::WrapMode::Word {
        label.set_wrap_mode(pango::WrapMode::Word);
    }
}

/// Below this a row has no room for its controls beside its text.
pub(crate) const NARROW_ROW: i32 = 480;

/// The box holding a row's title and subtitle, found by its style class,
/// the one place Settings reads libadwaita's row structure.
fn text_column(widget: &gtk::Widget) -> Option<gtk::Box> {
    if let Some(found) = widget
        .clone()
        .downcast::<gtk::Box>()
        .ok()
        .filter(|found| found.has_css_class("title"))
    {
        return Some(found);
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(found) = text_column(&next) {
            return Some(found);
        }
        child = next.next_sibling();
    }
    None
}

/// A row's controls: one horizontal line, centred on the row's text, beside
/// it while the row is wide and under it when it is narrow. Only large text
/// can leave them less room than one line, so only then do they wrap, in a
/// `FlowBox`: one sizes its row wrongly at normal text, stacking every
/// control over the next beside the text or under it.
pub fn place_controls(row: &adw::ActionRow, controls: Vec<gtk::Widget>) {
    let line = gtk::Box::builder()
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(8)
        .valign(gtk::Align::Center)
        .build();
    for control in &controls {
        control.set_valign(gtk::Align::BaselineCenter);
        line.append(control);
    }
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_valign(gtk::Align::Center);
    holder.append(&line);
    let layout = {
        let (holder, narrow) = (holder.downgrade(), Cell::new(true));
        Rc::new(move |is_narrow: Option<bool>| {
            let Some(holder) = holder.upgrade() else {
                return;
            };
            if let Some(is_narrow) = is_narrow {
                narrow.set(is_narrow);
            }
            let wrap = narrow.get() && crate::step_list_view::large_text();
            for control in &controls {
                match control.parent() {
                    Some(p) if p.is::<gtk::FlowBoxChild>() => flow.remove(&p),
                    Some(_) => line.remove(control),
                    None => {}
                }
                if wrap {
                    flow.append(control);
                } else {
                    line.append(control);
                }
            }
            let (old, new): (gtk::Widget, gtk::Widget) = if wrap {
                (line.clone().upcast(), flow.clone().upcast())
            } else {
                (flow.clone().upcast(), line.clone().upcast())
            };
            if old.parent().is_some() {
                holder.remove(&old);
            }
            if new.parent().is_none() {
                holder.append(&new);
            }
        })
    };
    if let Some(settings) = gtk::Settings::default() {
        let weak = Rc::downgrade(&layout);
        let id = settings.connect_gtk_xft_dpi_notify(move |_| {
            if let Some(layout) = weak.upgrade() {
                layout(None);
            }
        });
        let (settings, id) = (settings.downgrade(), Cell::new(Some(id)));
        row.connect_destroy(move |_| {
            if let (Some(settings), Some(id)) = (settings.upgrade(), id.take()) {
                settings.disconnect(id);
            }
        });
    }
    stack_when_narrow(row, &[holder.upcast()], move |narrow| layout(Some(narrow)));
}

/// Lay out `row`'s `ends`, its controls: as suffixes beside the text while
/// the row is wide, and on lines of their own under the text, right-aligned,
/// one over the next, while it is narrow, so the text keeps the row's width,
/// no word breaks and the row fits the window. `changed` hears each switch
/// with whether the row is now narrow. Suffixes keep the order of the calls
/// that added them, this one's among them. A row starts narrow, since the wide
/// layout is the one that needs room.
pub fn stack_when_narrow(
    row: &adw::ActionRow,
    ends: &[gtk::Widget],
    changed: impl Fn(bool) + 'static,
) {
    let Some(text) = text_column(row.upcast_ref()) else {
        for end in ends {
            row.add_suffix(end);
        }
        return;
    };
    let below = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::End)
        .margin_top(6)
        .build();
    text.append(&below);
    for end in ends {
        below.append(end);
    }
    // Holds the controls' place among the suffixes while they are below.
    let beside = gtk::Box::builder().spacing(6).visible(false).build();
    row.add_suffix(&beside);
    changed(true);
    let ends = ends.to_vec();
    let narrow = Cell::new(true);
    let (below, beside) = (below.downgrade(), beside.downgrade());
    row.add_tick_callback(move |row, _| {
        let (Some(below), Some(beside)) = (below.upgrade(), beside.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        let mut focused = None;
        if row.width() > 0 && narrow.get() != (row.width() < NARROW_ROW) {
            // Removing a focused suffix makes GTK move window focus to
            // the row. Keep the actual descendant (MenuButton's toggle,
            // for example), but never take focus from elsewhere.
            focused = row
                .root()
                .and_then(|root| GtkWindowExt::focus(root.downcast_ref::<gtk::Window>()?))
                .filter(|focus| {
                    ends.iter()
                        .any(|end| focus == end || focus.is_ancestor(end))
                });
            narrow.set(!narrow.get());
            for end in &ends {
                if narrow.get() {
                    beside.remove(end);
                    below.append(end);
                } else {
                    below.remove(end);
                    beside.append(end);
                }
            }
            below.set_visible(narrow.get());
            changed(narrow.get());
        }
        // Empty, it would still take the spacing around a suffix.
        beside.set_visible(!narrow.get() && ends.iter().any(WidgetExt::get_visible));
        if let Some(focused) = focused {
            focused.grab_focus();
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::pump_until;

    #[test]
    fn responsive_controls_keep_focus_when_reparented() {
        crate::ui::on_gtk_thread(|| {
            let row = adw::ActionRow::builder().title("Input").build();
            let button = gtk::MenuButton::builder()
                .label("Choose input")
                .popover(&gtk::Popover::new())
                .build();
            stack_when_narrow(&row, &[button.clone().upcast()], |_| {});
            let list = gtk::ListBox::new();
            list.append(&row);
            let window = gtk::Window::builder()
                .child(&list)
                .default_width(800)
                .build();
            window.present();
            // Focus before the initial wide tick moves the control out of
            // its starting narrow layout, just as an editor does on open.
            assert!(button.grab_focus());
            let focused = GtkWindowExt::focus(&window).expect("control focus");
            assert!(focused == button || focused.is_ancestor(&button));
            let focus_kept = || GtkWindowExt::focus(&window) == Some(focused.clone());
            assert!(
                pump_until(5000, || row.width() >= NARROW_ROW),
                "the row never got wide: {}",
                row.width()
            );
            assert!(
                pump_until(5000, focus_kept),
                "focus was not kept through the first layout"
            );
            for width in [360, 800] {
                // A size asked for while the window's last configure is in
                // flight is dropped, and asking again for the same size is a
                // no-op: ask for one pixel more on every other try.
                let right_side = || (row.width() < NARROW_ROW) == (width < NARROW_ROW);
                let resized = (0..20).any(|attempt| {
                    window.set_default_size(width + attempt % 2, 200);
                    pump_until(250, right_side)
                });
                assert!(
                    resized,
                    "a window {width} wide never put the row on the right side of {NARROW_ROW}: {}",
                    row.width()
                );
                assert!(
                    pump_until(5000, focus_kept),
                    "focus was not kept when the window became {width} wide"
                );
            }
            window.destroy();
        });
    }

    mod turned {
        use gtk::glib;
        use gtk::graphene::Point;
        use gtk::prelude::*;
        use gtk::subclass::prelude::*;
        use gtk4 as gtk;

        mod imp {
            use super::*;

            #[derive(Debug, Default)]
            pub struct Turned;

            #[glib::object_subclass]
            impl ObjectSubclass for Turned {
                const NAME: &'static str = "MynaTestTurned";
                type Type = super::Turned;
                type ParentType = gtk::LayoutManager;
            }
            impl ObjectImpl for Turned {}
            impl LayoutManagerImpl for Turned {
                fn measure(
                    &self,
                    widget: &gtk::Widget,
                    orientation: gtk::Orientation,
                    _for_size: i32,
                ) -> (i32, i32, i32, i32) {
                    let mut total = 0;
                    let mut child = widget.first_child();
                    while let Some(at) = child {
                        let (_, natural, _, _) = at.measure(orientation, -1);
                        total = if orientation == gtk::Orientation::Horizontal {
                            total + natural + 8
                        } else {
                            total.max(natural)
                        };
                        child = at.next_sibling();
                    }
                    (total, total, -1, -1)
                }

                fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
                    let _ = width;
                    let mut x = 0;
                    let mut child = widget.first_child();
                    while let Some(at) = child {
                        let (_, w, _, _) = at.measure(gtk::Orientation::Horizontal, -1);
                        let (xf, wf, hf) = (
                            crate::ui::narrow::audit::px(x),
                            crate::ui::narrow::audit::px(w),
                            crate::ui::narrow::audit::px(height),
                        );
                        let place = gtk::gsk::Transform::new().translate(&Point::new(xf, 0.0));
                        let transform = if at.next_sibling().is_none() {
                            place
                                .translate(&Point::new(wf / 2.0, hf / 2.0))
                                .rotate(30.0)
                                .translate(&Point::new(-wf / 2.0, -hf / 2.0))
                        } else {
                            place
                        };
                        at.allocate(w, height, -1, Some(transform));
                        x += w + 8;
                        child = at.next_sibling();
                    }
                }
            }
        }

        glib::wrapper! {
            pub struct Turned(ObjectSubclass<imp::Turned>) @extends gtk::LayoutManager;
        }
    }

    #[test]
    fn a_widget_turned_in_its_place_does_not_lie_on_its_neighbour() {
        crate::ui::on_gtk_thread(|| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            line.set_layout_manager(Some(glib::Object::new::<turned::Turned>()));
            line.append(&gtk::Label::new(Some("Settling")));
            let spinner = gtk::DrawingArea::builder()
                .content_width(16)
                .content_height(142)
                .build();
            line.append(&spinner);
            let window = gtk::Window::builder().child(&line).build();
            window.present();
            crate::processing_ui::tests::pump(200);
            let bounds = spinner.compute_bounds(&line).expect("bounds");
            assert!(
                bounds.width() > 40.0,
                "the turn widens its bounds: {bounds:?}"
            );
            assert_eq!(
                audit::overlapping_siblings(line.upcast_ref()),
                Vec::<String>::new()
            );
            window.destroy();
        });
    }
}

/// What a narrow window must never show, read off the laid-out labels.
#[cfg(test)]
pub(crate) mod audit {
    use gtk::glib;
    use gtk::prelude::*;
    use gtk4 as gtk;
    use libadwaita as adw;

    /// The widgets under `root`.
    fn descendants(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let mut child = root.first_child();
        while let Some(widget) = child {
            out.push(widget.clone());
            descendants(&widget, out);
            child = widget.next_sibling();
        }
    }

    /// Whether `widget` has some text under it that a reader would say.
    fn has_words(widget: &gtk::Widget) -> bool {
        let mut all = vec![widget.clone()];
        descendants(widget, &mut all);
        all.iter().any(|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|l| !l.text().trim().is_empty())
                || w.downcast_ref::<adw::ButtonContent>()
                    .is_some_and(|c| !c.label().trim().is_empty())
        })
    }

    /// Whether a screen reader has a name to say for `widget`.
    fn is_named(widget: &gtk::Widget) -> bool {
        if gtk::test_accessible_has_property(widget, gtk::AccessibleProperty::Label)
            || gtk::test_accessible_has_relation(widget, gtk::AccessibleRelation::LabelledBy)
            || widget.tooltip_text().is_some_and(|t| !t.is_empty())
            // libadwaita names the controls of its rows after the row.
            || widget.ancestor(adw::PreferencesRow::static_type()).is_some()
        {
            return true;
        }
        let own = |text: Option<glib::GString>| text.is_some_and(|t| !t.is_empty());
        if let Some(b) = widget.downcast_ref::<gtk::Button>() {
            return own(b.label()) || has_words(widget);
        }
        if let Some(b) = widget.downcast_ref::<gtk::ToggleButton>() {
            return own(b.label()) || has_words(widget);
        }
        if let Some(b) = widget.downcast_ref::<gtk::MenuButton>() {
            return own(b.label()) || has_words(widget);
        }
        if let Some(b) = widget.downcast_ref::<gtk::CheckButton>() {
            return own(b.label()) || has_words(widget);
        }
        false
    }

    /// A size in pixels, as a float.
    pub(crate) fn px(pixels: i32) -> f32 {
        f32::from(i16::try_from(pixels).unwrap_or(i16::MAX))
    }

    /// Where its parent put `widget`: x, y, width, height. A spinner turns
    /// about its centre, and its bounds in the parent turn with it, but its
    /// size and its centre stay what the layout gave it.
    fn laid_out(widget: &gtk::Widget, parent: &gtk::Widget) -> Option<(f32, f32, f32, f32)> {
        let bounds = widget.compute_bounds(parent)?;
        let (w, h) = (px(widget.width()), px(widget.height()));
        Some((
            bounds.x() + bounds.width() / 2.0 - w / 2.0,
            bounds.y() + bounds.height() / 2.0 - h / 2.0,
            w,
            h,
        ))
    }

    /// Every pair of shown siblings of a box or grid under `root` that lie
    /// on each other: a suffix over its title.
    pub(crate) fn overlapping_siblings(root: &gtk::Widget) -> Vec<String> {
        let mut widgets = vec![root.clone()];
        descendants(root, &mut widgets);
        let mut found = Vec::new();
        for parent in widgets.iter().filter(|w| {
            w.is_mapped() && (w.is::<gtk::Box>() || w.is::<gtk::Grid>() || w.is::<gtk::CenterBox>())
        }) {
            let mut shown = Vec::new();
            let mut child = parent.first_child();
            while let Some(c) = child {
                if c.is_mapped() && c.width() > 0 && c.height() > 0 {
                    shown.push(c.clone());
                }
                child = c.next_sibling();
            }
            for (i, a) in shown.iter().enumerate() {
                for b in &shown[i + 1..] {
                    let (Some(x), Some(y)) = (laid_out(a, parent), laid_out(b, parent)) else {
                        continue;
                    };
                    let wide = x.0 + x.2 - 2.0 > y.0 && y.0 + y.2 - 2.0 > x.0;
                    let high = x.1 + x.3 - 2.0 > y.1 && y.1 + y.3 - 2.0 > x.1;
                    if wide && high {
                        found.push(format!(
                            "{} {:?} at {:?} lies on {} {:?} at {:?} in {} {}x{}",
                            a.type_().name(),
                            a.widget_name(),
                            x,
                            b.type_().name(),
                            b.widget_name(),
                            y,
                            parent.type_().name(),
                            parent.width(),
                            parent.height(),
                        ));
                    }
                }
            }
        }
        found
    }

    /// Every shown widget under `root` given less height than its content
    /// needs at its width: a row that cuts what it holds.
    pub(crate) fn short_widgets(root: &gtk::Widget) -> Vec<String> {
        let mut widgets = vec![root.clone()];
        descendants(root, &mut widgets);
        widgets
            .iter()
            .filter(|w| w.is_mapped() && w.height() > 0 && !w.is::<gtk::ScrolledWindow>())
            // A title bar shows one line of a title, and a bare test window's
            // own controls are not the page's.
            .filter(|w| {
                [
                    gtk::WindowHandle::static_type(),
                    gtk::WindowControls::static_type(),
                    gtk::HeaderBar::static_type(),
                    adw::HeaderBar::static_type(),
                    adw::WindowTitle::static_type(),
                ]
                .iter()
                .all(|kind| w.ancestor(*kind).is_none())
            })
            .filter(|w| {
                // A scroller or a viewport is meant to be shorter than what it holds.
                w.ancestor(gtk::ScrolledWindow::static_type()).is_none()
                    || w.is::<gtk::ScrolledWindow>()
            })
            .filter_map(|w| {
                let (min, _, _, _) = w.measure(gtk::Orientation::Vertical, w.width());
                (min > w.height() + 1).then(|| {
                    let text = w
                        .downcast_ref::<gtk::Label>()
                        .map(|l| l.text().chars().take(40).collect::<String>())
                        .unwrap_or_default();
                    format!(
                        "{} {:?} {text:?} is {} px high and needs {min}, in {}",
                        w.type_().name(),
                        w.widget_name(),
                        w.height(),
                        w.parent()
                            .map_or_else(String::new, |p| p.type_().name().to_owned()),
                    )
                })
            })
            .collect()
    }

    /// Every shown control under `root` laid out smaller than a pixel in
    /// either direction: present for a reader, gone for the eye.
    pub(crate) fn collapsed_controls(root: &gtk::Widget) -> Vec<String> {
        let mut widgets = vec![root.clone()];
        descendants(root, &mut widgets);
        widgets
            .iter()
            .filter(|w| w.is_mapped() && w.can_target())
            .filter(|w| w.is::<gtk::Button>() || w.is::<gtk::Switch>() || w.is::<gtk::Entry>())
            .filter(|w| w.width() < 2 || w.height() < 2)
            .map(|w| {
                format!(
                    "{} {:?} is {}x{}",
                    w.type_().name(),
                    w.widget_name(),
                    w.width(),
                    w.height()
                )
            })
            .collect()
    }

    /// Every shown control under `root` that a screen reader could only
    /// call by its role: an icon button, an entry or a switch with no name.
    pub(crate) fn unnamed_controls(root: &gtk::Widget) -> Vec<String> {
        let mut widgets = vec![root.clone()];
        descendants(root, &mut widgets);
        widgets
            .iter()
            .filter(|w| w.is_mapped())
            .filter(|w| {
                w.is::<gtk::Button>()
                    || w.is::<gtk::ToggleButton>()
                    || w.is::<gtk::MenuButton>()
                    || w.is::<gtk::CheckButton>()
                    || w.is::<gtk::Switch>()
                    || w.is::<gtk::Entry>()
                    || w.is::<gtk::SpinButton>()
                    || w.is::<gtk::DropDown>()
                    || w.is::<gtk::Scale>()
            })
            // A toggle inside a menu button is named by the button.
            .filter(|w| {
                w.ancestor(gtk::MenuButton::static_type())
                    .is_none_or(|m| m == **w)
            })
            .filter(|w| !is_named(w))
            .map(|w| {
                format!(
                    "{} {:?} has no name (in {})",
                    w.type_().name(),
                    w.widget_name(),
                    w.ancestor(gtk::Window::static_type())
                        .map_or_else(String::new, |p| p.type_().name().to_owned()),
                )
            })
            .collect()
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
                    let start = usize::try_from(line.start_index()).unwrap();
                    let before = text.get(..start).and_then(|t| t.chars().last());
                    if before.is_some_and(|c| !c.is_whitespace() && c != '-') {
                        found.push(format!("breaks a word: {}", describe(label)));
                        break;
                    }
                }
            } else if let Some(view) = widget.downcast_ref::<gtk::TextView>()
                && matches!(
                    view.wrap_mode(),
                    gtk::WrapMode::Char | gtk::WrapMode::WordChar
                )
            {
                found.push(format!("text view breaks words: {:?}", view.type_().name()));
            }
        }
        found
    }
}
