//! The portal shortcut row in the confined Settings app.
//!
//! Binding the desktop's GlobalShortcuts shortcut is explicit setup, not a
//! side effect of dictation. The daemon publishes `Setup` and accepts
//! `RequestShortcut`; this row shows the state and drives it.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde::Deserialize;

use crate::ui;

const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";

/// The daemon's `Setup` property.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct SetupReport {
    #[serde(default)]
    pub(crate) model_ready: bool,
    #[serde(default)]
    pub(crate) shortcut: String,
    #[serde(default)]
    pub(crate) complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowPlan {
    pub(crate) subtitle: String,
    pub(crate) button: Option<String>,
    pub(crate) sensitive: bool,
}

/// The row's copy and button for the daemon's setup state (`None` when no
/// daemon owns the name).
pub(crate) fn plan(report: Option<&SetupReport>) -> RowPlan {
    match report.map(|report| report.shortcut.as_str()) {
        Some("bound") => RowPlan {
            subtitle: gettextrs::gettext(
                "Super+T is set up. Change it in your desktop's keyboard settings.",
            ),
            button: None,
            sensitive: false,
        },
        Some("pending") => RowPlan {
            subtitle: gettextrs::gettext("Finish adding the shortcut in the desktop dialog."),
            button: None,
            sensitive: false,
        },
        Some("declined") => RowPlan {
            subtitle: gettextrs::gettext(
                "Shortcut setup was cancelled. Restart Myna Settings to try again.",
            ),
            button: None,
            sensitive: false,
        },
        Some("unavailable") => RowPlan {
            subtitle: gettextrs::gettext("The keyboard shortcut service is not available."),
            button: None,
            sensitive: false,
        },
        Some("unbound") => RowPlan {
            subtitle: gettextrs::gettext("Not set up"),
            button: Some(gettextrs::gettext("Set Up Shortcut")),
            sensitive: true,
        },
        _ => RowPlan {
            subtitle: gettextrs::gettext("Myna is not running"),
            button: Some(gettextrs::gettext("Set Up Shortcut")),
            sensitive: false,
        },
    }
}

pub(crate) struct ShortcutSetup {
    row: adw::ActionRow,
    button: gtk::Button,
    overlay: adw::ToastOverlay,
    report: RefCell<Option<SetupReport>>,
}

impl ShortcutSetup {
    pub(crate) fn install(page: &ui::MynaPage, overlay: &adw::ToastOverlay) -> Rc<Self> {
        // The portal owns the glyph/key caps; the row only needs its setup
        // button and state text.
        page.shortcut_keys().set_visible(false);
        let button = page.shortcut_button();
        button.set_visible(true);
        let setup = Rc::new(Self {
            row: page.shortcut_row(),
            button: button.clone(),
            overlay: overlay.clone(),
            report: RefCell::new(None),
        });
        setup.apply(None);
        let weak = Rc::downgrade(&setup);
        button.connect_clicked(move |_| {
            if let Some(setup) = weak.upgrade() {
                setup.request();
            }
        });
        let weak = Rc::downgrade(&setup);
        crate::text_models::follow_property("Setup", move |json| {
            if let Some(setup) = weak.upgrade() {
                let report = json
                    .as_deref()
                    .and_then(|json| serde_json::from_str::<SetupReport>(json).ok());
                setup.apply(report);
            }
        });
        setup
    }

    fn apply(&self, report: Option<SetupReport>) {
        let plan = plan(report.as_ref());
        self.row
            .set_subtitle(&crate::markup::escape_markup(&plan.subtitle));
        self.row
            .update_property(&[gtk::accessible::Property::Description(&plan.subtitle)]);
        match &plan.button {
            Some(label) => {
                self.button.set_label(label);
                self.button.set_visible(true);
                self.button.set_sensitive(plan.sensitive);
            }
            None => self.button.set_visible(false),
        }
        *self.report.borrow_mut() = report;
    }

    /// Whether the shortcut still needs setup; used by the menu's setup action.
    pub(crate) fn needs_setup(&self) -> bool {
        self.report
            .borrow()
            .as_ref()
            .is_some_and(|report| report.shortcut == "unbound")
    }

    pub(crate) fn request(&self) {
        if let Some(report) = self.report.borrow().as_ref() {
            if report.shortcut != "unbound" {
                return;
            }
        }
        self.button.set_sensitive(false);
        self.row
            .set_subtitle(&crate::markup::escape_markup(&gettextrs::gettext(
                "Opening the shortcut dialog…",
            )));
        let overlay = self.overlay.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = match gio::bus_get_future(gio::BusType::Session).await {
                Ok(connection) => {
                    connection
                        .call_future(
                            Some(DICTATION_BUS),
                            DICTATION_PATH,
                            DICTATION_BUS,
                            "RequestShortcut",
                            None,
                            None,
                            gio::DBusCallFlags::NO_AUTO_START,
                            2_000,
                        )
                        .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                glib::g_warning!(
                    crate::LOG_DOMAIN,
                    "could not request the portal shortcut: {error}"
                );
                overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                    "Could not open the shortcut dialog.",
                )));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_setup_state_has_its_own_row() {
        let bound = plan(Some(&SetupReport {
            model_ready: true,
            shortcut: "bound".into(),
            complete: true,
        }));
        assert!(bound.button.is_none());
        let unbound = plan(Some(&SetupReport {
            model_ready: true,
            shortcut: "unbound".into(),
            complete: false,
        }));
        assert_eq!(unbound.button.as_deref(), Some("Set Up Shortcut"));
        assert!(unbound.sensitive);
        let pending = plan(Some(&SetupReport {
            model_ready: false,
            shortcut: "pending".into(),
            complete: false,
        }));
        assert!(pending.button.is_none());
        let missing = plan(None);
        assert!(!missing.sensitive);
        assert_eq!(missing.subtitle, "Myna is not running");
    }
}
