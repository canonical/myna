//! The speech model card: the first group on the confined Dictation page.
//!
//! One row per connected provider, plus a row saying no provider is connected.
//! The card never installs anything itself: the provider's model RPC does, and
//! this only asks, then polls. `snapctl` exposes no download percentage, so
//! the download is one indeterminate spinner and never a fake progress bar;
//! the estimate in the subtitle is the model's own download size.
//!
//! Polling is 1 s while work is in flight and 5 s otherwise. The idle poll is
//! not decoration: a component installed out of band (a local `.comp` while
//! the provider runs) has to flip the card to ready without a restart, and
//! only a fresh `status` call can see it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::command::CancellationToken;
use crate::ports::{
    ModelProvider, ModelProviderError, ModelState, ProviderModel, ProviderRef, ProviderStatus,
};

/// Failed polls ignored before the card stops claiming the last state it saw.
/// One refused connection is a provider restarting; three in a row is a
/// provider that is not there.
const FAILURES_BEFORE_NOT_RUNNING: u32 = 3;

/// The snap App Center opens when no provider names one: the family the
/// schema calls the shared default (`speech-model`'s empty value runs it).
const DEFAULT_MODEL_SNAP: &str = "myna-parakeet";

/// How often the card asks a provider. Busy work changes within seconds;
/// an idle provider is only watched for an out-of-band component install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tick {
    pub busy: Duration,
    pub idle: Duration,
}

impl Default for Tick {
    fn default() -> Self {
        Self {
            busy: Duration::from_secs(1),
            idle: Duration::from_secs(5),
        }
    }
}

/// What one provider's row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CardState {
    /// The first poll has not answered yet.
    Checking,
    /// No provider is connected, or the connected one is not serving.
    NotRunning,
    Absent,
    Downloading,
    Ready {
        name: String,
        bytes: Option<u64>,
    },
    Error {
        message: String,
    },
}

/// The words and controls a state renders to. Pure, so every state's copy is
/// tested without a display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderPlan {
    pub title: String,
    pub subtitle: String,
    pub primary: Option<String>,
    /// `suggested-action` or `destructive-action`, where the button wants one.
    pub primary_style: Option<&'static str>,
    pub secondary: Option<String>,
    pub spinner: bool,
    pub badge: Option<&'static str>,
}

/// The state a provider's answer maps to.
pub(crate) fn state_of(status: &ProviderStatus) -> CardState {
    match status.state {
        ModelState::Absent => CardState::Absent,
        ModelState::Downloading => CardState::Downloading,
        ModelState::Ready => {
            let served = served_model(status);
            CardState::Ready {
                name: served
                    .map(|model| model.name.clone())
                    .unwrap_or_else(|| gettextrs::gettext("Speech model")),
                bytes: served.and_then(|model| model.bytes),
            }
        }
        ModelState::Error => CardState::Error {
            message: status
                .message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map_or_else(
                    || gettextrs::gettext("The speech model could not be installed."),
                    str::to_owned,
                ),
        },
        ModelState::Unknown => CardState::Error {
            message: gettextrs::gettext(
                "Myna Settings does not recognize the speech model's state.",
            ),
        },
    }
}

/// The model the provider serves: the id it names, or the first it lists.
fn served_model(status: &ProviderStatus) -> Option<&ProviderModel> {
    status
        .model
        .as_deref()
        .and_then(|id| status.models.iter().find(|model| model.id == id))
        .or_else(|| status.models.first())
}

pub(crate) fn render_plan(state: &CardState) -> RenderPlan {
    match state {
        CardState::Checking => RenderPlan {
            title: gettextrs::gettext("Checking the speech model…"),
            subtitle: String::new(),
            primary: None,
            primary_style: None,
            secondary: None,
            spinner: true,
            badge: None,
        },
        CardState::NotRunning => RenderPlan {
            title: gettextrs::gettext("The speech model is not running"),
            subtitle: gettextrs::gettext(
                "Connect a speech model, or open Myna in App Center to install one.",
            ),
            primary: Some(gettextrs::gettext("Retry")),
            primary_style: None,
            secondary: Some(gettextrs::gettext("Open in App Center")),
            spinner: false,
            badge: None,
        },
        CardState::Absent => RenderPlan {
            title: gettextrs::gettext("Speech model not installed"),
            subtitle: gettextrs::gettext(
                "Myna needs a speech model to transcribe speech. Downloading it takes about 700 MB and only happens once.",
            ),
            primary: Some(gettextrs::gettext("Download")),
            primary_style: Some("suggested-action"),
            secondary: None,
            spinner: false,
            badge: None,
        },
        CardState::Downloading => RenderPlan {
            title: gettextrs::gettext("Downloading the speech model…"),
            subtitle: gettextrs::gettext(
                "About 700 MB. You can close this window; the download continues.",
            ),
            primary: None,
            primary_style: None,
            secondary: None,
            spinner: true,
            badge: None,
        },
        CardState::Ready { name, bytes } => RenderPlan {
            title: ready_title(name, *bytes),
            subtitle: String::new(),
            primary: Some(gettextrs::gettext("Remove")),
            primary_style: Some("destructive-action"),
            secondary: None,
            spinner: false,
            badge: Some("object-select-symbolic"),
        },
        CardState::Error { message } => RenderPlan {
            title: gettextrs::gettext("Could not install the speech model"),
            subtitle: message.clone(),
            primary: Some(gettextrs::gettext("Retry")),
            primary_style: None,
            secondary: None,
            spinner: false,
            badge: Some("dialog-error-symbolic"),
        },
    }
}

/// `Parakeet · 812 MB on disk`, or the name alone when the provider reports
/// no size.
fn ready_title(name: &str, bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return name.to_owned();
    };
    // TRANSLATORS: {name} is the speech model's name and {size} its size on
    // disk, such as "812 MB".
    let frame = gettextrs::gettext("{name} · {size} on disk");
    frame
        .replace("{name}", name)
        .replace("{size}", &crate::onboarding_ui::download_size(bytes))
}

/// The snap App Center should show: the provider's own, else the default
/// family.
fn app_center_snap(provider: Option<&ProviderRef>) -> &str {
    provider.map_or(DEFAULT_MODEL_SNAP, |provider| provider.snap.as_str())
}

/// The row's key: the share is unique per connection, where a snap name is
/// not (two revisions of the same provider may be connected at once).
fn key_of(provider: &ProviderRef) -> String {
    provider.share.to_string_lossy().into_owned()
}

struct CardRow {
    row: adw::ActionRow,
    spinner: gtk::Spinner,
    badge: gtk::Image,
    primary: gtk::Button,
    secondary: gtk::Button,
    state: CardState,
}

impl CardRow {
    fn new(key: &str, card: Weak<ModelCard>) -> Self {
        let row = adw::ActionRow::builder().activatable(false).build();
        row.set_subtitle_lines(0);
        row.update_property(&[gtk::accessible::Property::Description("")]);

        let spinner = gtk::Spinner::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        row.add_prefix(&spinner);
        let badge = gtk::Image::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        row.add_prefix(&badge);

        let primary = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let secondary = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        actions.append(&secondary);
        actions.append(&primary);
        row.add_suffix(&actions);

        let key = key.to_owned();
        primary.connect_clicked({
            let card = card.clone();
            let key = key.clone();
            move |_| {
                if let Some(card) = card.upgrade() {
                    card.primary_clicked(&key);
                }
            }
        });
        secondary.connect_clicked({
            let card = card.clone();
            move |_| {
                if let Some(card) = card.upgrade() {
                    card.secondary_clicked(&key);
                }
            }
        });

        Self {
            row,
            spinner,
            badge,
            primary,
            secondary,
            state: CardState::Checking,
        }
    }

    fn render(&mut self, state: CardState) {
        let plan = render_plan(&state);
        self.row
            .set_title(&crate::markup::escape_markup(&plan.title));
        self.row
            .set_subtitle(&crate::markup::escape_markup(&plan.subtitle));
        self.row
            .update_property(&[gtk::accessible::Property::Description(&plan.subtitle)]);
        self.spinner.set_spinning(plan.spinner);
        self.spinner.set_visible(plan.spinner);
        self.badge.set_visible(plan.badge.is_some());
        if let Some(icon) = plan.badge {
            self.badge.set_icon_name(Some(icon));
        }
        self.primary.set_visible(plan.primary.is_some());
        if let Some(label) = &plan.primary {
            self.primary.set_label(label);
        }
        for class in ["suggested-action", "destructive-action"] {
            self.primary.remove_css_class(class);
        }
        if let Some(style) = plan.primary_style {
            self.primary.add_css_class(style);
        }
        self.secondary.set_visible(plan.secondary.is_some());
        if let Some(label) = &plan.secondary {
            self.secondary.set_label(label);
        }
        self.state = state;
    }
}

/// The card's group, its rows and the poll that keeps them current.
pub(crate) struct ModelCard {
    group: adw::PreferencesGroup,
    provider: Rc<dyn ModelProvider>,
    overlay: adw::ToastOverlay,
    /// The window a confirmation dialog is presented over.
    window: gtk::Widget,
    cancellation: CancellationToken,
    tick: Tick,
    rows: RefCell<BTreeMap<String, CardRow>>,
    /// Every provider as of the last scan, keyed like the rows.
    providers: RefCell<BTreeMap<String, ProviderRef>>,
    /// The last successful answer, which names the model to install.
    statuses: RefCell<BTreeMap<String, ProviderStatus>>,
    failures: RefCell<BTreeMap<String, u32>>,
    /// The row shown when nothing is connected.
    no_provider: RefCell<Option<CardRow>>,
    polling: Cell<bool>,
}

impl ModelCard {
    /// Build the card and start polling. The caller puts [`ModelCard::group`]
    /// on the page; nothing is asked of the provider before the main loop
    /// turns.
    pub(crate) fn install(
        provider: Rc<dyn ModelProvider>,
        overlay: &adw::ToastOverlay,
        window: &impl IsA<gtk::Widget>,
        cancellation: CancellationToken,
    ) -> Rc<Self> {
        Self::with_tick(provider, overlay, window, cancellation, Tick::default())
    }

    fn with_tick(
        provider: Rc<dyn ModelProvider>,
        overlay: &adw::ToastOverlay,
        window: &impl IsA<gtk::Widget>,
        cancellation: CancellationToken,
        tick: Tick,
    ) -> Rc<Self> {
        let card = Rc::new(Self {
            group: adw::PreferencesGroup::builder()
                .title(gettextrs::gettext("Speech model"))
                .build(),
            provider,
            overlay: overlay.clone(),
            window: window.clone().upcast(),
            cancellation,
            tick,
            rows: RefCell::new(BTreeMap::new()),
            providers: RefCell::new(BTreeMap::new()),
            statuses: RefCell::new(BTreeMap::new()),
            failures: RefCell::new(BTreeMap::new()),
            no_provider: RefCell::new(None),
            polling: Cell::new(false),
        });
        card.show_no_provider();
        card.start_polling();
        card
    }

    pub(crate) fn group(&self) -> adw::PreferencesGroup {
        self.group.clone()
    }

    /// What the menu's "Set Up Dictation…" does: start the model's download
    /// when one is offered, and say so when there is nothing to do.
    pub(crate) fn activate_primary(self: &Rc<Self>) {
        let key = self
            .rows
            .borrow()
            .iter()
            .find(|(_, row)| {
                matches!(
                    row.state,
                    CardState::Absent | CardState::Error { .. } | CardState::NotRunning
                )
            })
            .map(|(key, _)| key.clone());
        if let Some(key) = key {
            self.primary_clicked(&key);
            return;
        }
        let no_provider = self
            .no_provider
            .borrow()
            .as_ref()
            .is_some_and(|row| row.state == CardState::NotRunning);
        if no_provider {
            self.primary_clicked("");
            return;
        }
        self.toast(&gettextrs::gettext("Myna is set up."));
    }

    fn start_polling(self: &Rc<Self>) {
        if self.polling.replace(true) {
            return;
        }
        let card = Rc::downgrade(self);
        let cancellation = self.cancellation.clone();
        glib::spawn_future_local(async move {
            loop {
                if cancellation.is_cancelled() {
                    break;
                }
                let Some(strong) = card.upgrade() else {
                    break;
                };
                strong.refresh().await;
                let tick = if strong.is_busy() {
                    strong.tick.busy
                } else {
                    strong.tick.idle
                };
                drop(strong);
                glib::timeout_future(tick).await;
            }
        });
    }

    fn is_busy(&self) -> bool {
        self.rows
            .borrow()
            .values()
            .any(|row| row.state == CardState::Downloading)
    }

    async fn refresh(self: &Rc<Self>) {
        let providers = self.provider.scan();
        let mut seen = BTreeSet::new();
        for provider in &providers {
            let key = key_of(provider);
            seen.insert(key.clone());
            self.providers
                .borrow_mut()
                .insert(key.clone(), provider.clone());
            if self.rows.borrow().get(&key).is_none() {
                self.add_row(&key);
            }
            if provider.socket.is_none() {
                self.failures.borrow_mut().remove(&key);
                self.set_state(&key, CardState::NotRunning);
                continue;
            }
            match self
                .provider
                .status(provider, self.cancellation.clone())
                .await
            {
                Ok(status) => {
                    self.failures.borrow_mut().remove(&key);
                    self.statuses
                        .borrow_mut()
                        .insert(key.clone(), status.clone());
                    self.set_state(&key, state_of(&status));
                }
                Err(ModelProviderError::Cancelled) => return,
                Err(error) => self.poll_failed(&key, error),
            }
        }
        self.forget_vanished(&seen);
        if providers.is_empty() {
            self.show_no_provider();
        } else {
            self.hide_no_provider();
        }
    }

    /// A failed poll keeps the state the card already shows until it has
    /// failed [`FAILURES_BEFORE_NOT_RUNNING`] times in a row: one refused
    /// connection is a provider restarting, not a missing model.
    fn poll_failed(&self, key: &str, error: ModelProviderError) {
        let count = {
            let mut failures = self.failures.borrow_mut();
            let count = failures.entry(key.to_owned()).or_insert(0);
            *count += 1;
            *count
        };
        if count < FAILURES_BEFORE_NOT_RUNNING {
            return;
        }
        let state = match error {
            ModelProviderError::Unreachable => CardState::NotRunning,
            ModelProviderError::Refused
            | ModelProviderError::Protocol
            | ModelProviderError::Timeout
            | ModelProviderError::Cancelled => CardState::Error {
                message: error.message(),
            },
        };
        self.set_state(key, state);
    }

    fn add_row(self: &Rc<Self>, key: &str) {
        let row = CardRow::new(key, Rc::downgrade(self));
        self.group.add(&row.row);
        self.rows.borrow_mut().insert(key.to_owned(), row);
    }

    fn forget_vanished(&self, seen: &BTreeSet<String>) {
        let vanished: Vec<String> = self
            .rows
            .borrow()
            .keys()
            .filter(|key| !seen.contains(*key))
            .cloned()
            .collect();
        for key in vanished {
            if let Some(row) = self.rows.borrow_mut().remove(&key) {
                self.group.remove(&row.row);
            }
            self.providers.borrow_mut().remove(&key);
            self.statuses.borrow_mut().remove(&key);
            self.failures.borrow_mut().remove(&key);
        }
    }

    fn show_no_provider(self: &Rc<Self>) {
        if self.no_provider.borrow().is_some() {
            return;
        }
        let key = String::new();
        let mut row = CardRow::new(&key, Rc::downgrade(self));
        row.render(CardState::NotRunning);
        self.group.add(&row.row);
        *self.no_provider.borrow_mut() = Some(row);
    }

    fn hide_no_provider(&self) {
        if let Some(row) = self.no_provider.borrow_mut().take() {
            self.group.remove(&row.row);
        }
    }

    fn set_state(&self, key: &str, state: CardState) {
        if let Some(row) = self.rows.borrow_mut().get_mut(key) {
            row.render(state);
            return;
        }
        if let Some(row) = self.no_provider.borrow_mut().as_mut() {
            row.render(state);
        }
    }

    fn state_of_key(&self, key: &str) -> Option<CardState> {
        self.rows
            .borrow()
            .get(key)
            .map(|row| row.state.clone())
            .or_else(|| {
                self.no_provider
                    .borrow()
                    .as_ref()
                    .map(|row| row.state.clone())
            })
    }

    fn primary_clicked(self: &Rc<Self>, key: &str) {
        match self.state_of_key(key) {
            Some(CardState::Absent | CardState::Error { .. }) => self.download(key),
            Some(CardState::Ready { .. }) => self.confirm_remove(key),
            Some(CardState::NotRunning) => self.retry(key),
            Some(CardState::Checking | CardState::Downloading) | None => {}
        }
    }

    fn secondary_clicked(self: &Rc<Self>, key: &str) {
        let snap = app_center_snap(self.providers.borrow().get(key)).to_owned();
        let uri = format!("snap://{snap}");
        if let Err(error) =
            gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
        {
            glib::g_warning!(crate::LOG_DOMAIN, "could not open {uri}: {error}");
            self.toast(&gettextrs::gettext("Could not open App Center."));
        }
    }

    fn retry(self: &Rc<Self>, key: &str) {
        if key.is_empty() {
            // The no-provider row: rescan and ask again.
            self.refresh_now();
        } else {
            self.set_state(key, CardState::Checking);
            self.refresh_now();
        }
    }

    fn refresh_now(self: &Rc<Self>) {
        let card = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Some(card) = card.upgrade() {
                card.refresh().await;
            }
        });
    }

    fn download(self: &Rc<Self>, key: &str) {
        let Some(provider) = self.providers.borrow().get(key).cloned() else {
            return;
        };
        let model = self
            .statuses
            .borrow()
            .get(key)
            .and_then(|status| status.model.clone());
        let Some(model) = model else {
            self.toast(&gettextrs::gettext(
                "The speech model is not available yet. Try again in a moment.",
            ));
            return;
        };
        self.set_state(key, CardState::Downloading);
        let card = Rc::downgrade(self);
        let cancellation = self.cancellation.clone();
        let model_provider = self.provider.clone();
        let state_key = key.to_owned();
        glib::spawn_future_local(async move {
            let result = model_provider
                .install(&provider, &model, cancellation.clone())
                .await;
            let Some(card) = card.upgrade() else {
                return;
            };
            if cancellation.is_cancelled() {
                return;
            }
            match result {
                // Accepted is a start: ask again now, then the poll takes
                // over at the busy interval.
                Ok(()) => card.refresh().await,
                Err(error) => card.set_state(
                    &state_key,
                    CardState::Error {
                        message: error.message(),
                    },
                ),
            }
        });
    }

    fn confirm_remove(self: &Rc<Self>, key: &str) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettextrs::gettext("Remove the speech model?"))
            .body(gettextrs::gettext(
                "Dictation will not work until you download the model again.",
            ))
            .build();
        dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
        dialog.add_response("remove", &gettextrs::gettext("Remove"));
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let card = Rc::downgrade(self);
        let key = key.to_owned();
        dialog.connect_response(None, move |dialog, response| {
            if response == "remove" {
                if let Some(card) = card.upgrade() {
                    card.remove(&key);
                }
            }
            dialog.close();
        });
        dialog.present(Some(&self.window));
    }

    fn remove(self: &Rc<Self>, key: &str) {
        let Some(provider) = self.providers.borrow().get(key).cloned() else {
            return;
        };
        let Some(model) = self
            .statuses
            .borrow()
            .get(key)
            .and_then(|status| status.model.clone())
        else {
            return;
        };
        self.set_state(key, CardState::Downloading);
        let card = Rc::downgrade(self);
        let cancellation = self.cancellation.clone();
        let model_provider = self.provider.clone();
        let state_key = key.to_owned();
        glib::spawn_future_local(async move {
            let result = model_provider
                .remove(&provider, &model, cancellation.clone())
                .await;
            let Some(card) = card.upgrade() else {
                return;
            };
            if cancellation.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => card.refresh().await,
                Err(error) => card.set_state(
                    &state_key,
                    CardState::Error {
                        message: error.message(),
                    },
                ),
            }
        });
    }

    fn toast(&self, text: &str) {
        self.overlay.add_toast(adw::Toast::new(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::cell::RefCell as StdRefCell;

    fn provider_status(state: ModelState, name: &str, bytes: Option<u64>) -> ProviderStatus {
        ProviderStatus {
            state,
            model: Some("model-parakeet-int8".into()),
            engine: None,
            message: None,
            models: vec![ProviderModel {
                id: "model-parakeet-int8".into(),
                name: name.into(),
                state,
                bytes,
                message: None,
            }],
        }
    }

    #[test]
    fn every_model_state_has_its_card_state() {
        let cases = [
            (ModelState::Absent, CardState::Absent),
            (ModelState::Downloading, CardState::Downloading),
            (
                ModelState::Ready,
                CardState::Ready {
                    name: "Parakeet".into(),
                    bytes: Some(812_000_000),
                },
            ),
            (
                ModelState::Error,
                CardState::Error {
                    message: "The snap is not from the store.".into(),
                },
            ),
            (
                ModelState::Unknown,
                CardState::Error {
                    message: "Myna Settings does not recognize the speech model's state.".into(),
                },
            ),
        ];
        for (model_state, expected) in cases {
            let mut status = provider_status(model_state, "Parakeet", Some(812_000_000));
            status.message = (model_state == ModelState::Error)
                .then(|| "The snap is not from the store.".to_owned());
            assert_eq!(state_of(&status), expected, "{model_state:?}");
        }
    }

    /// A ready model with no size reported still names itself; the size is
    /// optional, the name is not.
    #[test]
    fn a_ready_model_without_a_size_shows_its_name_alone() {
        let status = provider_status(ModelState::Ready, "Parakeet", None);
        assert_eq!(
            state_of(&status),
            CardState::Ready {
                name: "Parakeet".into(),
                bytes: None
            }
        );
        assert_eq!(render_plan(&state_of(&status)).title, "Parakeet");
    }

    /// The design's four faces, in words: absent offers a download, busy
    /// shows a spinner and no percentage, ready shows the name and size,
    /// error shows the provider's message and a retry.
    #[test]
    fn the_plans_say_what_each_state_means() {
        let absent = render_plan(&CardState::Absent);
        assert_eq!(absent.title, "Speech model not installed");
        assert!(absent.subtitle.contains("700 MB"));
        assert_eq!(absent.primary.as_deref(), Some("Download"));
        assert_eq!(absent.primary_style, Some("suggested-action"));

        let busy = render_plan(&CardState::Downloading);
        assert_eq!(busy.title, "Downloading the speech model…");
        assert!(busy.subtitle.contains("close this window"));
        assert!(busy.spinner);
        assert_eq!(busy.primary, None, "no button can cancel a snapd change");

        let ready = render_plan(&CardState::Ready {
            name: "Parakeet".into(),
            bytes: Some(812_000_000),
        });
        assert!(
            ready.title.starts_with("Parakeet · 812"),
            "{:?}",
            ready.title
        );
        assert!(ready.title.ends_with("MB on disk"), "{:?}", ready.title);
        assert_eq!(ready.primary.as_deref(), Some("Remove"));
        assert_eq!(ready.primary_style, Some("destructive-action"));
        assert_eq!(ready.badge, Some("object-select-symbolic"));

        let error = render_plan(&CardState::Error {
            message: "The snap is not from the store.".into(),
        });
        assert_eq!(error.title, "Could not install the speech model");
        assert_eq!(error.subtitle, "The snap is not from the store.");
        assert_eq!(error.primary.as_deref(), Some("Retry"));
    }

    /// No provider and a provider that is not serving read alike, and both
    /// offer App Center as well as a retry.
    #[test]
    fn a_missing_provider_offers_a_retry_and_app_center() {
        let plan = render_plan(&CardState::NotRunning);
        assert_eq!(plan.title, "The speech model is not running");
        assert_eq!(plan.primary.as_deref(), Some("Retry"));
        assert_eq!(plan.secondary.as_deref(), Some("Open in App Center"));
        assert!(!plan.spinner);
    }

    #[test]
    fn app_center_opens_the_providers_snap_or_the_default_family() {
        let provider = ProviderRef {
            snap: "myna-whisper".into(),
            share: std::path::PathBuf::from("/share"),
            socket: None,
        };
        assert_eq!(app_center_snap(Some(&provider)), "myna-whisper");
        assert_eq!(app_center_snap(None), DEFAULT_MODEL_SNAP);
    }

    /// One refused connection is a provider restarting; the third in a row
    /// is a provider that is not there.
    #[test]
    fn three_failed_polls_turn_a_row_into_not_running() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            let card = test_card(fake.clone());
            let key = "/share/provider".to_owned();
            card.add_row(&key);
            card.set_state(&key, CardState::Absent);
            for expected in [CardState::Absent, CardState::Absent, CardState::NotRunning] {
                card.poll_failed(&key, ModelProviderError::Unreachable);
                assert_eq!(card.state_of_key(&key), Some(expected));
            }
        });
    }

    /// The card asks again until an out-of-band component shows up, then
    /// stops offering the download.
    #[test]
    fn an_out_of_band_install_flips_the_card_to_ready() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));
            fake.set_status(provider_status(
                ModelState::Ready,
                "Parakeet",
                Some(812_000_000),
            ));
            card.refresh_now();
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Ready { .. })
                )
            });
            let row = card.rows.borrow();
            let row = row.get(&provider_key()).expect("the provider's row");
            assert!(row.primary.is_visible());
            assert_eq!(row.primary.label().as_deref(), Some("Remove"));
        });
    }

    /// Download asks the provider for the model its last answer named, and
    /// the poll then shows the state the provider reports.
    #[test]
    fn download_installs_the_served_model_and_polls_to_ready() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));

            card.primary_clicked(&provider_key());
            pump_until(|| !fake.installs.borrow().is_empty());
            assert_eq!(fake.installs.borrow().as_slice(), ["model-parakeet-int8"]);
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Ready { .. })
                )
            });
        });
    }

    /// A refused install is the row's error, not a hang: the button comes
    /// back as Retry.
    #[test]
    fn a_refused_install_reads_as_an_error_with_a_retry() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            fake.refuse_installs.set(true);
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));

            card.primary_clicked(&provider_key());
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Error { .. })
                )
            });
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::Error {
                    message: "The speech model refused the request.".into()
                })
            );
        });
    }

    fn provider_key() -> String {
        "/share/provider".to_owned()
    }

    fn test_card(fake: Rc<FakeProvider>) -> Rc<ModelCard> {
        let overlay = adw::ToastOverlay::new();
        let window = gtk::Window::new();
        ModelCard::with_tick(
            fake,
            &overlay,
            &window,
            CancellationToken::new(),
            Tick {
                busy: Duration::from_millis(10),
                idle: Duration::from_millis(10),
            },
        )
    }

    fn pump_until(condition: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !condition() && std::time::Instant::now() < deadline {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(condition(), "the card never reached the expected state");
    }

    /// The provider the card talks to: scripted answers, and the install
    /// flips it to ready so the poll has something to find.
    #[derive(Default)]
    struct FakeProvider {
        status: StdRefCell<Option<ProviderStatus>>,
        installs: StdRefCell<Vec<String>>,
        removals: StdRefCell<Vec<String>>,
        refuse_installs: Cell<bool>,
    }

    impl FakeProvider {
        fn set_status(&self, status: ProviderStatus) {
            *self.status.borrow_mut() = Some(status);
        }
    }

    #[async_trait(?Send)]
    impl ModelProvider for FakeProvider {
        fn scan(&self) -> Vec<ProviderRef> {
            vec![ProviderRef {
                snap: "myna-parakeet".into(),
                share: std::path::PathBuf::from("/share/provider"),
                socket: Some(std::path::PathBuf::from("/share/provider/myna.sock")),
            }]
        }

        async fn status(
            &self,
            _provider: &ProviderRef,
            _cancellation: CancellationToken,
        ) -> Result<ProviderStatus, ModelProviderError> {
            self.status
                .borrow()
                .clone()
                .ok_or(ModelProviderError::Unreachable)
        }

        async fn install(
            &self,
            _provider: &ProviderRef,
            model: &str,
            _cancellation: CancellationToken,
        ) -> Result<(), ModelProviderError> {
            if self.refuse_installs.get() {
                return Err(ModelProviderError::Refused);
            }
            self.installs.borrow_mut().push(model.to_owned());
            self.set_status(provider_status(
                ModelState::Ready,
                "Parakeet",
                Some(812_000_000),
            ));
            Ok(())
        }

        async fn remove(
            &self,
            _provider: &ProviderRef,
            model: &str,
            _cancellation: CancellationToken,
        ) -> Result<(), ModelProviderError> {
            self.removals.borrow_mut().push(model.to_owned());
            self.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            Ok(())
        }
    }
}
