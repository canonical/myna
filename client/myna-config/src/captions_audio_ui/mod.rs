//! The For Developers group of the Captions tab: save what the captions hear
//! to a folder, to look into them later.
//!
//! The daemon is confined, so the folder is shared with it through the
//! document portal when it is chosen. A store whose schema predates the keys
//! gets no group.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use gtk4::glib::{self, variant::ToVariant};
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_settings::captions_audio::{KEY_FOLDER, KEY_SAVE, reachable};

use crate::processing_ui::ProcessingUi;
use myna_control::file_grant::GrantError;

struct SaveAudio {
    ui: Weak<ProcessingUi>,
    settings: gio::Settings,
    switch: gtk::Switch,
    folder: adw::ActionRow,
    syncing: Cell<bool>,
}

/// The group, or `None` where the store cannot hold the choice.
pub(crate) fn group(ui: &Rc<ProcessingUi>) -> Option<adw::PreferencesGroup> {
    built(ui).map(|(group, _)| group)
}

fn built(ui: &Rc<ProcessingUi>) -> Option<(adw::PreferencesGroup, Rc<SaveAudio>)> {
    let gettext = gettextrs::gettext;
    let settings = ui.settings.clone();
    let schema = settings.settings_schema()?;
    if ![KEY_SAVE, KEY_FOLDER].iter().all(|key| schema.has_key(key)) {
        return None;
    }
    let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
    switch.update_property(&[gtk::accessible::Property::Label(&gettext("Save Audio"))]);
    let save = adw::ActionRow::builder()
        .title(gettext("Save Audio"))
        .subtitle(gettext(
            "Keeps everything the captions hear, about 115 MB an hour. Nothing is deleted for you.",
        ))
        .title_lines(0)
        .subtitle_lines(0)
        .activatable_widget(&switch)
        .build();
    save.add_suffix(&switch);
    let icon = gtk::Image::from_icon_name("folder-open-symbolic");
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    let folder = adw::ActionRow::builder()
        .title(gettext("Audio Folder…"))
        .use_markup(false)
        .subtitle_lines(0)
        .activatable(true)
        .build();
    folder.add_suffix(&icon);

    let this = Rc::new(SaveAudio {
        ui: Rc::downgrade(ui),
        settings,
        switch,
        folder,
        syncing: Cell::new(false),
    });
    this.refresh();
    this.switch.connect_active_notify({
        let this = Rc::downgrade(&this);
        move |_| {
            if let Some(this) = this.upgrade().filter(|t| !t.syncing.get()) {
                this.switched();
            }
        }
    });
    this.folder.connect_activated({
        let this = Rc::downgrade(&this);
        move |_| {
            if let Some(this) = this.upgrade() {
                this.choose(false);
            }
        }
    });

    let group = adw::PreferencesGroup::builder()
        .title(gettext("For Developers"))
        .build();
    group.add(&save);
    group.add(&this.folder);
    let id = this.settings.connect_changed(None, {
        let this = Rc::downgrade(&this);
        move |_, key| {
            if [KEY_SAVE, KEY_FOLDER].contains(&key) {
                if let Some(this) = this.upgrade() {
                    this.refresh();
                }
            }
        }
    });
    // The group owns the controls' state until it goes.
    let id = RefCell::new(Some(id));
    group.connect_destroy({
        let this = Rc::clone(&this);
        move |_| {
            if let Some(id) = id.take() {
                this.settings.disconnect(id);
            }
        }
    });
    Some((group, this))
}

impl SaveAudio {
    /// The folder chosen, if one ever was.
    fn chosen(&self) -> Option<PathBuf> {
        let (path, grant) = self.settings.value(KEY_FOLDER).get::<(String, String)>()?;
        (!grant.is_empty()).then(|| PathBuf::from(path))
    }

    /// Show what is stored. Showing writes nothing.
    fn refresh(&self) {
        let chosen = self.chosen();
        self.syncing.set(true);
        self.switch
            .set_active(self.settings.boolean(KEY_SAVE) && chosen.is_some());
        self.syncing.set(false);
        self.folder.set_subtitle(&match chosen {
            None => gettextrs::gettext("Not chosen yet"),
            Some(folder) if reachable(&folder) => folder.display().to_string(),
            // TRANSLATORS: {folder} is a folder's path.
            Some(folder) => gettextrs::gettext("{folder} is gone. Choose another")
                .replace("{folder}", &folder.display().to_string()),
        });
    }

    fn switched(self: &Rc<Self>) {
        let on = self.switch.is_active();
        // On needs somewhere to save to: ask, and stay off when none is given.
        if on && !self.chosen().is_some_and(|folder| reachable(&folder)) {
            self.refresh_off();
            self.choose(true);
            return;
        }
        self.store_on(on);
    }

    fn refresh_off(&self) {
        self.syncing.set(true);
        self.switch.set_active(false);
        self.syncing.set(false);
    }

    fn store_on(&self, on: bool) {
        if let Err(e) = self.settings.set_boolean(KEY_SAVE, on) {
            myna_core::info_log!("config", "cannot store the captions audio switch: {e}");
        }
    }

    /// Ask for the folder and share it with the daemon; `then_on` switches
    /// saving on once it is.
    fn choose(self: &Rc<Self>, then_on: bool) {
        let dialog = gtk::FileDialog::builder()
            .title(gettextrs::gettext("Folder for Captions Audio"))
            .accept_label(gettextrs::gettext("Save Audio Here"))
            .modal(true)
            .build();
        if let Some(folder) = self.chosen().filter(|f| reachable(f)) {
            dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let window = self.folder.root().and_downcast::<gtk::Window>();
        let this = Rc::downgrade(self);
        dialog.select_folder(window.as_ref(), gio::Cancellable::NONE, move |picked| {
            // A dismissed chooser is an error that says nothing.
            let Some(path) = picked.ok().and_then(|f| f.path()) else {
                return;
            };
            glib::spawn_future_local(Self::picked(this, path, then_on));
        });
    }

    /// Share the folder picked with the daemon, and save there from now on.
    async fn picked(this: Weak<Self>, path: PathBuf, then_on: bool) {
        let daemon = myna_control::daemon_packaging::read().await;
        let granted = myna_control::file_grant::grant_folder(&daemon, &path).await;
        if let Some(this) = this.upgrade() {
            this.granted(&path, granted, then_on);
        }
    }

    fn granted(&self, picked: &Path, granted: Result<PathBuf, GrantError>, then_on: bool) {
        match granted {
            Ok(grant) => {
                let pair = (
                    picked.to_string_lossy().into_owned(),
                    grant.to_string_lossy().into_owned(),
                );
                if let Err(e) = self.settings.set_value(KEY_FOLDER, &pair.to_variant()) {
                    myna_core::info_log!("config", "cannot store the captions audio folder: {e}");
                    return;
                }
                if then_on {
                    self.store_on(true);
                }
            }
            Err(e) => {
                myna_core::info_log!("config", "audio folder {picked:?} not granted: {e}");
                if let Some(ui) = self.ui.upgrade() {
                    // TRANSLATORS: {folder} is a folder's name; {reason} is a
                    // sentence saying why.
                    let said = gettextrs::gettext("Myna cannot save to {folder}. {reason}");
                    let name = picked.file_name().unwrap_or_default().to_string_lossy();
                    ui.toast(crate::ui::error_toast(
                        &said
                            .replace("{reason}", &e.to_string())
                            .replace("{folder}", &name),
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
