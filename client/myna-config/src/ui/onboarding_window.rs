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
    #[template(resource = "/com/canonical/Myna/Config/ui/onboarding-window.ui")]
    pub struct OnboardingWindow {
        #[template_child]
        pub overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub navigation: TemplateChild<adw::NavigationView>,
        #[template_child]
        pub forward_button: TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for OnboardingWindow {
        const NAME: &'static str = "OnboardingWindow";
        type Type = super::OnboardingWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for OnboardingWindow {}
    impl WidgetImpl for OnboardingWindow {}
    impl WindowImpl for OnboardingWindow {}
    impl ApplicationWindowImpl for OnboardingWindow {}
    impl AdwApplicationWindowImpl for OnboardingWindow {}
}

glib::wrapper! {
    pub struct OnboardingWindow(ObjectSubclass<imp::OnboardingWindow>)
        @extends gtk::Widget, gtk::Window, gtk::ApplicationWindow, adw::ApplicationWindow,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root,
                    gtk::ShortcutManager, gio::ActionGroup, gio::ActionMap;
}

impl OnboardingWindow {
    pub fn new(application: &adw::Application) -> Self {
        super::register_resources();
        let window: Self = glib::Object::builder()
            .property("application", application)
            .build();
        super::narrow::install(&window);
        window
    }

    pub fn overlay(&self) -> adw::ToastOverlay {
        self.imp().overlay.get()
    }

    pub fn navigation(&self) -> adw::NavigationView {
        self.imp().navigation.get()
    }

    pub fn forward_button(&self) -> gtk::Button {
        self.imp().forward_button.get()
    }
}
