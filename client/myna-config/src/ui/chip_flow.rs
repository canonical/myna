//! Children laid out left to right at their natural widths, wrapping onto
//! a new line when the next one does not fit: a graph's chips. `GtkFlowBox`
//! aligns its children into columns, and libadwaita's `WrapBox` is 1.7,
//! newer than noble's 1.5.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;

const GAP: i32 = 5;

/// Where each of `widths` starts, as (x, line), wrapping at `width`. A
/// child wider than the line gets a line of its own.
pub(super) fn wrap(widths: &[i32], width: i32, gap: i32) -> Vec<(i32, usize)> {
    let mut placed = Vec::with_capacity(widths.len());
    let (mut x, mut line) = (0, 0);
    for &w in widths {
        if x > 0 && x + w > width {
            x = 0;
            line += 1;
        }
        placed.push((x, line));
        x += w + gap;
    }
    placed
}

#[cfg_attr(
    not(test),
    expect(
        clippy::wildcard_imports,
        reason = "gtk-rs subclass imp module shares parent imports"
    )
)]
mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct ChipFlow;

    #[glib::object_subclass]
    impl ObjectSubclass for ChipFlow {
        const NAME: &'static str = "MynaChipFlow";
        type Type = super::ChipFlow;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("chipflow");
            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for ChipFlow {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ChipFlow {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let children = self.obj().children();
            if orientation == gtk::Orientation::Horizontal {
                let min = children.iter().map(|c| c.measure(orientation, -1).0).max();
                let natural: i32 = children.iter().map(|c| c.measure(orientation, -1).1).sum();
                let gaps = GAP * (i32::try_from(children.len()).unwrap_or(i32::MAX) - 1).max(0);
                return (min.unwrap_or(0), natural + gaps, -1, -1);
            }
            let lines = self.lines(for_size);
            let height = lines.iter().map(|(_, h)| h).sum::<i32>()
                + GAP * (i32::try_from(lines.len()).unwrap_or(i32::MAX) - 1).max(0);
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let obj = self.obj();
            let rtl = obj.direction() == gtk::TextDirection::Rtl;
            let lines = self.lines(width);
            let mut tops = Vec::with_capacity(lines.len());
            let mut y = 0;
            for (_, h) in &lines {
                tops.push(y);
                y += h + GAP;
            }
            for (child, (x, w, line, h)) in obj.children().iter().zip(self.placed(width)) {
                let Some((&line_top, &(_, line_h))) = tops.get(line).zip(lines.get(line)) else {
                    continue;
                };
                let top = line_top + (line_h - h) / 2;
                let x = if rtl { width - x - w } else { x };
                child.size_allocate(&gtk::Allocation::new(x, top, w, h), -1);
            }
        }
    }

    impl ChipFlow {
        /// Each child's x, width, line and height at `width`.
        fn placed(&self, width: i32) -> Vec<(i32, i32, usize, i32)> {
            let children = self.obj().children();
            let width = if width < 0 { i32::MAX } else { width };
            let widths: Vec<i32> = children
                .iter()
                .map(|c| {
                    let (min, natural, _, _) = c.measure(gtk::Orientation::Horizontal, -1);
                    natural.min(width).max(min)
                })
                .collect();
            wrap(&widths, width, GAP)
                .into_iter()
                .zip(children.iter().zip(&widths))
                .map(|((x, line), (child, &w))| {
                    (x, w, line, child.measure(gtk::Orientation::Vertical, w).1)
                })
                .collect()
        }

        /// Each line's first child index and height.
        fn lines(&self, width: i32) -> Vec<(usize, i32)> {
            let mut lines: Vec<(usize, i32)> = Vec::new();
            for (i, (_, _, line, h)) in self.placed(width).into_iter().enumerate() {
                match lines.get_mut(line) {
                    Some(l) => l.1 = l.1.max(h),
                    None => lines.push((i, h)),
                }
            }
            lines
        }
    }
}

glib::wrapper! {
    pub struct ChipFlow(ObjectSubclass<imp::ChipFlow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ChipFlow {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl ChipFlow {
    pub fn append(&self, child: &impl IsA<gtk::Widget>) {
        child.set_parent(self);
    }

    fn children(&self) -> Vec<gtk::Widget> {
        let mut all = Vec::new();
        let mut child = self.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if widget.should_layout() {
                all.push(widget);
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::wrap;

    /// Chips fill a line, then wrap; one too wide for any line sits alone.
    #[test]
    fn chips_wrap_at_the_width() {
        assert_eq!(wrap(&[40, 40, 40], 100, 8), [(0, 0), (48, 0), (0, 1)]);
        assert_eq!(wrap(&[200, 10], 100, 8), [(0, 0), (0, 1)]);
        assert_eq!(wrap(&[10, 200], 100, 8), [(0, 0), (0, 1)]);
        assert_eq!(wrap(&[], 100, 8), <[(i32, usize); 0]>::default());
    }
}
