use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::subclass::types::ObjectSubclassIsExt;
use gtk::{CompositeTemplate, glib};
use gtk4 as gtk;
use libadwaita as adw;

#[cfg_attr(
    not(test),
    expect(
        clippy::wildcard_imports,
        reason = "gtk-rs subclass imp module shares parent imports"
    )
)]
mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/com/canonical/Myna/Config/ui/onboarding-components.ui")]
    pub struct OnboardingComponents {
        #[template_child]
        pub description: TemplateChild<crate::ui::BalancedLabel>,
        #[template_child]
        pub install_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub install_labels: TemplateChild<gtk::Stack>,
        #[template_child]
        pub status: TemplateChild<gtk::Box>,
        #[template_child]
        pub status_spinner: TemplateChild<gtk::Spinner>,
        #[template_child]
        pub status_warning: TemplateChild<gtk::Image>,
        #[template_child]
        pub status_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub status_progress: TemplateChild<gtk::ProgressBar>,
        #[template_child]
        pub cancel_button: TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for OnboardingComponents {
        const NAME: &'static str = "OnboardingComponents";
        type Type = super::OnboardingComponents;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            <crate::ui::BalancedLabel as StaticTypeExt>::ensure_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for OnboardingComponents {}
    impl WidgetImpl for OnboardingComponents {}
    impl BinImpl for OnboardingComponents {}
}

glib::wrapper! {
    pub struct OnboardingComponents(ObjectSubclass<imp::OnboardingComponents>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// What the line under the button shows.
#[derive(Debug)]
pub enum ComponentsStatus<'a> {
    Hidden,
    /// Dimmed text, such as the download size.
    Note(&'a str),
    /// A spinner beside what is under way.
    Busy(&'a str),
    /// A spinner, what is installing and a bar of how far it has come, from
    /// 0 to 1.
    Installing(&'a str, f64),
    Warning(&'a str),
}

impl OnboardingComponents {
    pub fn new() -> Self {
        super::register_resources();
        let page: Self = glib::Object::builder().build();
        page.keep_bottom_in_view();
        page
    }

    /// A page scrolled to its end stays there as the status line grows to
    /// more lines, so Cancel does not slip below the Next bar: "Still
    /// waiting for the store" is four lines at large text. A page the
    /// reader has not scrolled down is left alone.
    fn keep_bottom_in_view(&self) {
        let Some(scroller) = self.child().and_downcast::<gtk::ScrolledWindow>() else {
            return;
        };
        let adjustment = scroller.vadjustment();
        let at_end = std::rc::Rc::new(std::cell::Cell::new(false));
        adjustment.connect_value_changed({
            let at_end = std::rc::Rc::clone(&at_end);
            move |adjustment| {
                let (upper, page) = (adjustment.upper(), adjustment.page_size());
                at_end.set(upper > page && adjustment.value() >= upper - page - 1.0);
            }
        });
        // After this layout pass: a value set during it is not drawn until
        // the next one.
        adjustment.connect_changed(move |adjustment| {
            if at_end.get() {
                let adjustment = adjustment.clone();
                glib::idle_add_local_once(move || {
                    adjustment.set_value(adjustment.upper() - adjustment.page_size());
                });
            }
        });
    }

    /// The line under the title.
    pub fn description(&self) -> gtk::Label {
        self.imp().description.text_label()
    }

    pub fn install_button(&self) -> gtk::Button {
        self.imp().install_button.get()
    }

    /// The button's label as shown: its child is a stack of every label, so
    /// it keeps one width.
    pub fn install_label(&self) -> String {
        self.imp()
            .install_labels
            .visible_child()
            .and_then(|child| child.downcast::<gtk::Label>().ok())
            .map(|label| label.label().to_string())
            .unwrap_or_default()
    }

    /// Show the button's `offer`, `installing` or `installed` label.
    pub fn show_install_label(&self, name: &str) {
        let imp = self.imp();
        imp.install_labels.set_visible_child_name(name);
        let label = self.install_label();
        imp.install_button
            .update_property(&[gtk::accessible::Property::Label(&label)]);
    }

    /// What the install button adds to its name: the download size, or the
    /// step while a run goes; empty for nothing.
    pub fn describe_install(&self, text: &str) {
        let button = &self.imp().install_button;
        if text.is_empty() {
            button.reset_property(gtk::AccessibleProperty::Description);
        } else {
            button.update_property(&[gtk::accessible::Property::Description(text)]);
        }
    }

    pub fn status(&self) -> gtk::Box {
        self.imp().status.get()
    }

    pub fn status_spinner(&self) -> gtk::Spinner {
        self.imp().status_spinner.get()
    }

    pub fn status_warning(&self) -> gtk::Image {
        self.imp().status_warning.get()
    }

    pub fn status_label(&self) -> gtk::Label {
        self.imp().status_label.get()
    }

    /// Stops the install under way.
    pub fn cancel_button(&self) -> gtk::Button {
        self.imp().cancel_button.get()
    }

    /// Cancel under the status line while an install runs; dimmed once
    /// pressed, so the page keeps its height.
    pub fn show_cancel(&self, shown: bool, enabled: bool) {
        let button = &self.imp().cancel_button;
        let appears = shown && !button.is_visible();
        button.set_visible(shown);
        button.set_sensitive(enabled);
        // With large text the page is taller than the window, and the button
        // would wait below the Next bar for a scroll nobody knows to make.
        if appears {
            self.scroll_to_status();
        }
    }

    pub fn status_progress(&self) -> gtk::ProgressBar {
        self.imp().status_progress.get()
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public UI API takes ComponentsStatus by value"
    )]
    pub fn show_status(&self, status: ComponentsStatus) {
        let imp = self.imp();
        let (text, busy, warning) = match status {
            ComponentsStatus::Hidden => ("", false, false),
            ComponentsStatus::Note(text) => (text, false, false),
            ComponentsStatus::Busy(text) | ComponentsStatus::Installing(text, _) => {
                (text, true, false)
            }
            ComponentsStatus::Warning(text) => (text, false, true),
        };
        // The bar stays for the whole install, so it never vanishes between
        // one download and the next; it shows only for an install.
        match status {
            ComponentsStatus::Installing(_, fraction) => {
                imp.status_progress.set_fraction(fraction);
                imp.status_progress.set_visible(true);
            }
            ComponentsStatus::Hidden
            | ComponentsStatus::Note(_)
            | ComponentsStatus::Busy(_)
            | ComponentsStatus::Warning(_) => imp.status_progress.set_visible(false),
        }
        // The line keeps its room when empty, so the centred column does not
        // jump as it comes and goes.
        let was_warning = imp.status_warning.is_visible();
        imp.status_spinner.set_visible(busy);
        imp.status_spinner.set_spinning(busy);
        imp.status_warning.set_visible(warning);
        // A failure that replaces the progress line is as new as a line that
        // appears: the reader has to see it.
        let appears =
            !text.is_empty() && (imp.status_label.label().is_empty() || (warning && !was_warning));
        imp.status_label.set_label(text);
        if appears {
            self.scroll_to_status();
        }
        let note = !busy && !warning;
        if note != imp.status_label.has_css_class("dim-label") {
            if note {
                imp.status_label.add_css_class("dim-label");
            } else {
                imp.status_label.remove_css_class("dim-label");
            }
        }
        imp.status
            .update_state(&[gtk::accessible::State::Busy(busy)]);
    }
}

impl OnboardingComponents {
    /// Where the status line and Cancel are, when large text makes the page taller than
    /// the window and the line would wait below the Next bar for a scroll
    /// nobody knows to make. Only as it appears, or turns into a warning:
    /// after that the reader keeps the page where they put it.
    fn scroll_to_status(&self) {
        let page = self.downgrade();
        glib::idle_add_local_once(move || {
            let scroller = page
                .upgrade()
                .and_then(|page| page.child())
                .and_downcast::<gtk::ScrolledWindow>();
            if let Some(scroller) = scroller {
                let adjustment = scroller.vadjustment();
                adjustment.set_value(adjustment.upper() - adjustment.page_size());
            }
        });
    }
}

impl Default for OnboardingComponents {
    fn default() -> Self {
        Self::new()
    }
}
