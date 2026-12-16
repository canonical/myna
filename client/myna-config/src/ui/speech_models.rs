use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::subclass::types::ObjectSubclassIsExt;
use gtk::glib;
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

    #[derive(Debug, Default)]
    pub struct SpeechModels {
        pub rows: std::cell::RefCell<Vec<adw::ActionRow>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SpeechModels {
        const NAME: &'static str = "SpeechModels";
        type Type = super::SpeechModels;
        type ParentType = adw::PreferencesGroup;
    }

    impl ObjectImpl for SpeechModels {}
    impl WidgetImpl for SpeechModels {}
    impl PreferencesGroupImpl for SpeechModels {}
}

glib::wrapper! {
    /// The speech model families Myna knows, each with its install and
    /// remove controls: the Speech Models part of the Plugins page.
    pub struct SpeechModels(ObjectSubclass<imp::SpeechModels>)
        @extends gtk::Widget, adw::PreferencesGroup,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SpeechModels {
    pub fn new() -> Self {
        glib::Object::builder().build()
    }

    /// Show `rows` in place of the ones shown before.
    pub fn replace_rows(&self, rows: Vec<adw::ActionRow>) {
        for row in self.imp().rows.replace(Vec::new()) {
            self.remove(&row);
        }
        for row in &rows {
            self.add(row);
        }
        self.imp().rows.replace(rows);
    }
}

impl Default for SpeechModels {
    fn default() -> Self {
        Self::new()
    }
}
