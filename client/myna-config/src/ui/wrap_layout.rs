//! A layout that sets its children in lines like words, wrapping at the
//! widget's width. `gtk::FlowBox` aligns its children in columns, and
//! `adw::WrapBox` needs libadwaita 1.7.

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

const SPACING: i32 = 6;

glib::wrapper! {
    pub struct WrapLayout(ObjectSubclass<imp::WrapLayout>) @extends gtk::LayoutManager;
}

impl WrapLayout {
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for WrapLayout {
    fn default() -> Self {
        Self::new()
    }
}

/// A child placed on a line, with its size.
struct Placed {
    child: gtk::Widget,
    width: i32,
    height: i32,
}

fn children(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut all = Vec::new();
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if widget.should_layout() {
            all.push(widget);
        }
    }
    all
}

/// `widget`'s children broken into lines no wider than `width`; a child
/// wider than the line gets a line of its own, shrunk to fit.
fn lines(widget: &gtk::Widget, width: i32) -> Vec<Vec<Placed>> {
    let mut lines: Vec<Vec<Placed>> = Vec::new();
    let mut used = 0;
    for child in children(widget) {
        let (min, natural, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
        let child_width = natural.min(width).max(min);
        let height = child.measure(gtk::Orientation::Vertical, child_width).1;
        let fits = lines
            .last()
            .is_some_and(|line| !line.is_empty() && used + SPACING + child_width <= width);
        if fits {
            used += SPACING + child_width;
        } else {
            lines.push(Vec::new());
            used = child_width;
        }
        if let Some(line) = lines.last_mut() {
            line.push(Placed {
                child,
                width: child_width,
                height,
            });
        }
    }
    lines
}

fn line_height(line: &[Placed]) -> i32 {
    line.iter().map(|p| p.height).max().unwrap_or_default()
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct WrapLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for WrapLayout {
        const NAME: &'static str = "MynaWrapLayout";
        type Type = super::WrapLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for WrapLayout {}

    impl LayoutManagerImpl for WrapLayout {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                let sizes: Vec<(i32, i32)> = children(widget)
                    .iter()
                    .map(|child| {
                        let (min, natural, _, _) = child.measure(orientation, -1);
                        (min, natural)
                    })
                    .collect();
                let min = sizes.iter().map(|s| s.0).max().unwrap_or_default();
                let gaps = SPACING * (sizes.len().saturating_sub(1) as i32);
                let natural = sizes.iter().map(|s| s.1).sum::<i32>() + gaps;
                return (min, natural, -1, -1);
            }
            let width = if for_size < 0 { i32::MAX } else { for_size };
            let lines = lines(widget, width);
            let gaps = SPACING * (lines.len().saturating_sub(1) as i32);
            let height = lines.iter().map(|l| line_height(l)).sum::<i32>() + gaps;
            (height, height, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, _height: i32, _baseline: i32) {
            let mut y = 0;
            for line in lines(widget, width) {
                let tall = line_height(&line);
                let mut x = 0;
                for placed in &line {
                    let top = y + (tall - placed.height) / 2;
                    placed.child.size_allocate(
                        &gtk::Allocation::new(x, top, placed.width, placed.height),
                        -1,
                    );
                    x += placed.width + SPACING;
                }
                y += tall + SPACING;
            }
        }
    }
}
