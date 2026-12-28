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
    #[template(resource = "/com/canonical/Myna/Config/ui/diagnostics-page.ui")]
    pub struct DiagnosticsPage {
        #[template_child]
        pub preferences_page: TemplateChild<adw::PreferencesPage>,
        #[template_child]
        pub setup_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub warnings_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub report_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub report_view: TemplateChild<gtk::TextView>,
        #[template_child]
        pub copy_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub refresh_button: TemplateChild<gtk::Button>,
        pub warning_rows: std::cell::RefCell<Vec<adw::ActionRow>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DiagnosticsPage {
        const NAME: &'static str = "DiagnosticsPage";
        type Type = super::DiagnosticsPage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for DiagnosticsPage {}
    impl WidgetImpl for DiagnosticsPage {}
    impl NavigationPageImpl for DiagnosticsPage {}
}

glib::wrapper! {
    pub struct DiagnosticsPage(ObjectSubclass<imp::DiagnosticsPage>)
        @extends gtk::Widget, adw::NavigationPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DiagnosticsPage {
    pub fn new() -> Self {
        super::register_resources();
        glib::Object::builder().build()
    }

    pub fn preferences_page(&self) -> adw::PreferencesPage {
        self.imp().preferences_page.get()
    }

    pub fn setup_group(&self) -> adw::PreferencesGroup {
        self.imp().setup_group.get()
    }

    pub fn warnings_group(&self) -> adw::PreferencesGroup {
        self.imp().warnings_group.get()
    }

    pub fn report_group(&self) -> adw::PreferencesGroup {
        self.imp().report_group.get()
    }

    /// The warnings shown now, in place of those shown before.
    pub fn set_warnings(&self, rows: impl IntoIterator<Item = adw::ActionRow>) {
        let group = self.warnings_group();
        let mut shown = self.imp().warning_rows.borrow_mut();
        for row in shown.drain(..) {
            group.remove(&row);
        }
        shown.extend(rows);
        for row in shown.iter() {
            group.add(row);
        }
        group.set_visible(!shown.is_empty());
    }

    pub fn report_view(&self) -> gtk::TextView {
        self.imp().report_view.get()
    }

    pub fn copy_button(&self) -> gtk::Button {
        self.imp().copy_button.get()
    }

    pub fn refresh_button(&self) -> gtk::Button {
        self.imp().refresh_button.get()
    }
}
impl Default for DiagnosticsPage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Orca announces a button by its accessible name, and the page is read
    /// the moment it is built: the name is in the template, so it is there
    /// before the main loop has run once.
    #[test]
    fn the_header_buttons_are_named_as_soon_as_they_are_built() {
        crate::ui::on_gtk_thread(|| {
            let page = DiagnosticsPage::new();
            for (name, button) in [
                ("refresh", page.refresh_button()),
                ("copy", page.copy_button()),
            ] {
                assert!(
                    gtk::test_accessible_has_property(&button, gtk::AccessibleProperty::Label),
                    "the {name} button has no accessible label"
                );
                assert!(
                    button.tooltip_text().is_some_and(|t| !t.is_empty()),
                    "the {name} button has no tooltip"
                );
            }
        });
    }
}
