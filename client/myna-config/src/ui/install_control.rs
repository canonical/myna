use adw::subclass::prelude::*;
use glib::subclass::types::ObjectSubclassIsExt;
use gtk::prelude::*;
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
    #[template(resource = "/com/canonical/Myna/Config/ui/install-control.ui")]
    pub struct InstallControl {
        #[template_child]
        pub button: TemplateChild<gtk::Button>,
        #[template_child]
        pub installing: TemplateChild<gtk::Box>,
        #[template_child]
        pub spinner: TemplateChild<gtk::Spinner>,
        #[template_child]
        pub progress: TemplateChild<gtk::Label>,
        #[template_child]
        pub installed: TemplateChild<gtk::Box>,
        #[template_child]
        pub in_use: TemplateChild<gtk::Box>,
        #[template_child]
        pub status: TemplateChild<gtk::Box>,
        #[template_child]
        pub actions: TemplateChild<gtk::Box>,
        /// What shows in place of Install where the runtime installs nothing.
        pub not_installed: std::cell::OnceCell<gtk::Label>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for InstallControl {
        const NAME: &'static str = "InstallControl";
        type Type = super::InstallControl;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for InstallControl {}
    impl WidgetImpl for InstallControl {}
    impl BoxImpl for InstallControl {}
}

glib::wrapper! {
    /// A row's end, in two columns: a status (a spinner with how far snapd
    /// has come, an "Installed" check, or "In use") and the actions (the
    /// Install button, or whatever the row adds, such as Remove).
    pub struct InstallControl(ObjectSubclass<imp::InstallControl>)
        @extends gtk::Widget, gtk::Box,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

/// A spinner and how far the install or enable has come.
#[derive(Debug, Clone)]
pub struct RowProgress {
    pub container: gtk::Box,
    pub spinner: gtk::Spinner,
    pub label: gtk::Label,
}

impl InstallControl {
    pub fn new() -> Self {
        super::register_resources();
        let control: Self = glib::Object::builder().build();
        // A runtime that installs nothing leaves the actions column empty.
        let installs = super::capabilities::can_install_providers();
        control.actions().set_visible(installs);
        if !installs {
            let label = super::capabilities::not_installed();
            label.set_visible(false);
            control.status().append(&label);
            let _unset = control.imp().not_installed.set(label);
        }
        control
    }

    pub fn button(&self) -> gtk::Button {
        self.imp().button.get()
    }

    /// The status column, for a size group that lines it up across rows.
    pub fn status(&self) -> gtk::Box {
        self.imp().status.get()
    }

    /// The action column, flush with the end; rows add their buttons here.
    pub fn actions(&self) -> gtk::Box {
        self.imp().actions.get()
    }

    pub fn in_use(&self) -> gtk::Box {
        self.imp().in_use.get()
    }

    pub fn installed(&self) -> gtk::Box {
        self.imp().installed.get()
    }

    pub fn progress(&self) -> RowProgress {
        let imp = self.imp();
        RowProgress {
            container: imp.installing.get(),
            spinner: imp.spinner.get(),
            label: imp.progress.get(),
        }
    }

    /// The button, named `accessible` to assistive technology, since rows
    /// side by side would all read "Install".
    pub fn show_offer(&self, label: &str, accessible: &str) {
        self.show(Some(label), None, false);
        let button = self.button();
        // A button is labelled by its label child, over any name set.
        button.reset_relation(gtk::AccessibleRelation::LabelledBy);
        button.update_property(&[gtk::accessible::Property::Label(accessible)]);
    }

    /// The spinner with snapd's download `percent`, while one is known.
    pub fn show_installing(&self, percent: Option<u8>) {
        self.show(None, Some(&installing_text(percent)), false);
    }

    /// The spinner with `text`, for work that is not an install.
    pub fn show_busy(&self, text: &str) {
        self.show(None, Some(text), false);
    }

    pub fn show_installed(&self) {
        self.show(None, None, true);
    }

    /// The "In use" check, for the model Myna runs on.
    pub fn show_in_use(&self) {
        self.show(None, None, false);
        self.imp().in_use.set_visible(true);
    }

    fn show(&self, button: Option<&str>, busy: Option<&str>, installed: bool) {
        let imp = self.imp();
        let offered = button.is_some();
        let button = button.filter(|_| super::capabilities::can_install_providers());
        if let Some(label) = imp.not_installed.get() {
            label.set_visible(offered);
        }
        imp.button.set_visible(button.is_some());
        if let Some(label) = button {
            imp.button.set_label(label);
        }
        imp.installing.set_visible(busy.is_some());
        imp.spinner.set_spinning(busy.is_some());
        if let Some(text) = busy {
            imp.progress.set_label(text);
        }
        imp.installed.set_visible(installed);
        imp.in_use.set_visible(false);
    }
}

impl Default for InstallControl {
    fn default() -> Self {
        Self::new()
    }
}

/// An install as it reads beside the spinner.
pub fn installing_text(percent: Option<u8>) -> String {
    match percent {
        Some(percent) => {
            // TRANSLATORS: {percent} is how much of the download has arrived, a number from 0 to 100.
            let frame = gettextrs::gettext("Installing {percent}%");
            frame.replace("{percent}", &percent.to_string())
        }
        None => gettextrs::gettext("Installing…"),
    }
}
