use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::subclass::types::ObjectSubclassIsExt;
use gtk::{CompositeTemplate, gio, glib};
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
    #[template(resource = "/com/canonical/Myna/Config/ui/main-window.ui")]
    pub struct MainWindow {
        #[template_child]
        pub overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub header_bar: TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub view_stack: TemplateChild<adw::ViewStack>,
        #[template_child]
        pub general_nav: TemplateChild<adw::NavigationView>,
        #[template_child]
        pub captions_nav: TemplateChild<adw::NavigationView>,
        #[template_child]
        pub transcribe_nav: TemplateChild<adw::NavigationView>,
        #[template_child]
        pub diagnostics_nav: TemplateChild<adw::NavigationView>,
        #[template_child]
        pub view_switcher_bar: TemplateChild<adw::ViewSwitcherBar>,
        #[template_child]
        pub version_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub relogin_banner: TemplateChild<adw::Banner>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MainWindow {
        const NAME: &'static str = "MainWindow";
        type Type = super::MainWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MainWindow {}
    impl WidgetImpl for MainWindow {}
    impl WindowImpl for MainWindow {}
    impl ApplicationWindowImpl for MainWindow {}
    impl AdwApplicationWindowImpl for MainWindow {}
}

glib::wrapper! {
    pub struct MainWindow(ObjectSubclass<imp::MainWindow>)
        @extends gtk::Widget, gtk::Window, gtk::ApplicationWindow, adw::ApplicationWindow,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
                    gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl MainWindow {
    pub fn new(application: &adw::Application) -> Self {
        super::register_resources();
        let window: Self = glib::Object::builder()
            .property("application", application)
            .build();
        super::narrow::install(&window);
        window.add_compact_tabs();
        // Its text holds a version, which is one long word.
        super::narrow::set_verbatim(&window.version_banner(), true);
        window
    }

    /// Below this the four tab titles do not fit side by side (the bar needs
    /// about 416 sp in English, more in longer translations): the tabs go
    /// into a menu in a bar of their own.
    const COMPACT_TABS: &'static str = "max-width: 440sp";

    /// The tabs as a menu button in a bar of its own under the pages, for a
    /// window too narrow for the tab bar. Libadwaita ellipsizes the bar's
    /// titles, and whole, four of them need about 270sp. In the header it
    /// shared the width with the window buttons, and a longer page title
    /// pushed the window past 360 px.
    fn add_compact_tabs(&self) {
        let imp = self.imp();
        let stack = imp.view_stack.get();
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let popover = gtk::Popover::builder().child(&list).build();
        let menu = gtk::MenuButton::builder()
            .popover(&popover)
            .always_show_arrow(true)
            .build();
        menu.add_css_class("flat");
        let pages = stack.pages();
        for index in 0..pages.n_items() {
            let Some(page) = pages.item(index).and_downcast::<adw::ViewStackPage>() else {
                continue;
            };
            let row = gtk::Box::builder().spacing(12).build();
            row.append(&gtk::Image::from_icon_name(
                page.icon_name().as_deref().unwrap_or_default(),
            ));
            row.append(
                &gtk::Label::builder()
                    .label(page.title().unwrap_or_default())
                    .xalign(0.0)
                    .wrap(true)
                    .build(),
            );
            let button = gtk::Button::builder().child(&row).build();
            button.add_css_class("flat");
            let name = page.name().unwrap_or_default();
            button.connect_clicked(glib::clone!(
                #[weak]
                stack,
                #[weak]
                popover,
                move |_| {
                    stack.set_visible_child_name(&name);
                    popover.popdown();
                }
            ));
            list.append(&button);
        }
        let follow = glib::clone!(
            #[weak]
            menu,
            move |stack: &adw::ViewStack| {
                let shown = stack
                    .visible_child()
                    .and_then(|child| stack.page(&child).title());
                let shown = shown.unwrap_or_default();
                menu.set_label(&shown);
                // The button's own name, not the names of everything its
                // popover lists.
                menu.update_property(&[gtk::accessible::Property::Label(&shown)]);
            }
        );
        follow(&stack);
        stack.connect_visible_child_notify(follow);
        let Ok(condition) = adw::BreakpointCondition::parse(Self::COMPACT_TABS) else {
            return;
        };
        let compact = adw::Breakpoint::new(condition);
        // A revealer still asks for its child's width while it is closed.
        let bar = imp.view_switcher_bar.get();
        compact.add_setter(&bar, "reveal", Some(&false.to_value()));
        compact.add_setter(&bar, "visible", Some(&false.to_value()));
        let Some(toolbar) = bar
            .ancestor(adw::ToolbarView::static_type())
            .and_downcast::<adw::ToolbarView>()
        else {
            return;
        };
        let tabs = gtk::ActionBar::new();
        tabs.set_center_widget(Some(&menu));
        tabs.set_visible(false);
        toolbar.add_bottom_bar(&tabs);
        compact.add_setter(&tabs, "visible", Some(&true.to_value()));
        compact.add_setter(&imp.header_bar.get(), "show-title", Some(&false.to_value()));
        self.add_breakpoint(compact);
    }

    pub fn overlay(&self) -> adw::ToastOverlay {
        self.imp().overlay.get()
    }

    pub fn view_stack(&self) -> adw::ViewStack {
        self.imp().view_stack.get()
    }

    pub fn general_nav(&self) -> adw::NavigationView {
        self.imp().general_nav.get()
    }

    pub fn captions_nav(&self) -> adw::NavigationView {
        self.imp().captions_nav.get()
    }

    pub fn transcribe_nav(&self) -> adw::NavigationView {
        self.imp().transcribe_nav.get()
    }

    pub fn diagnostics_nav(&self) -> adw::NavigationView {
        self.imp().diagnostics_nav.get()
    }

    pub fn view_switcher_bar(&self) -> adw::ViewSwitcherBar {
        self.imp().view_switcher_bar.get()
    }

    /// Says when Myna Settings and the myna snap are different builds.
    pub fn version_banner(&self) -> adw::Banner {
        self.imp().version_banner.get()
    }

    /// Says what waits for the next login, with the button that logs out.
    pub fn relogin_banner(&self) -> adw::Banner {
        self.imp().relogin_banner.get()
    }
}
