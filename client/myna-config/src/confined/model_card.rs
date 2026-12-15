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
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::command::CancellationToken;
use crate::ports::{
    ModelDecision, ModelFailure, ModelProvider, ModelProviderError, ModelState, ProviderModel,
    ProviderRef, ProviderStatus,
};

/// Failed polls ignored before the card stops claiming the last state it saw.
/// One refused connection is a provider restarting; three in a row is a
/// provider that is not there.
const FAILURES_BEFORE_NOT_RUNNING: u32 = 3;

/// How long an unconfirmed request keeps the row busy after the client's
/// authorization budget elapsed. The provider may still be finishing its
/// polkit check; until this has passed, a second request could authorize
/// twice, so the row stays pending and only polls.
const UNCONFIRMED_GRACE: Duration = Duration::from_secs(20);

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

/// Which privileged request a row is waiting on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Install,
    Remove,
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
    Installing,
    Removing,
    /// An install or remove request is on its way to the provider, or its
    /// polkit prompt is still open. The row owns the operation until status
    /// moves past the state it started from.
    Waiting {
        operation: Operation,
    },
    Ready {
        name: String,
        bytes: Option<u64>,
    },
    InstallFailed {
        message: String,
    },
    RemoveFailed {
        message: String,
    },
    /// The row cannot read the provider's state. Its Retry polls again; it
    /// never starts a privileged request.
    PollFailed {
        message: String,
    },
}

impl CardState {
    /// Whether the row is waiting on an operation that changes the model.
    fn busy(&self) -> bool {
        matches!(
            self,
            CardState::Downloading
                | CardState::Installing
                | CardState::Removing
                | CardState::Waiting { .. }
        )
    }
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
        ModelState::Installing => CardState::Installing,
        ModelState::Removing => CardState::Removing,
        ModelState::Ready => {
            let served = served_model(status);
            CardState::Ready {
                name: served
                    .map(|model| model.name.clone())
                    .unwrap_or_else(|| gettextrs::gettext("Speech model")),
                bytes: served.and_then(|model| model.bytes),
            }
        }
        ModelState::Error => {
            let message = status
                .message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map_or_else(
                    || gettextrs::gettext("The speech model could not be installed."),
                    str::to_owned,
                );
            match status.failure {
                Some(ModelFailure::Remove) => CardState::RemoveFailed { message },
                Some(ModelFailure::Install) | None => CardState::InstallFailed { message },
            }
        }
        // The provider answered, but not in a state this client knows: the
        // row's job is to read the state again, not to install over it.
        ModelState::Unknown => CardState::PollFailed {
            message: gettextrs::gettext(
                "Myna Settings does not recognize the speech model's state.",
            ),
        },
    }
}

/// The model the provider serves, by the id it names. The adapter has
/// already refused a catalog whose served model is unreadable; there is no
/// fallback to an inactive sibling.
fn served_model(status: &ProviderStatus) -> Option<&ProviderModel> {
    status
        .model
        .as_deref()
        .and_then(|id| status.models.iter().find(|model| model.id == id))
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
        CardState::Installing => RenderPlan {
            title: gettextrs::gettext("Installing the speech model…"),
            subtitle: gettextrs::gettext("The download is done; Myna is installing it."),
            primary: None,
            primary_style: None,
            secondary: None,
            spinner: true,
            badge: None,
        },
        CardState::Removing => RenderPlan {
            title: gettextrs::gettext("Removing the speech model…"),
            subtitle: gettextrs::gettext(
                "Myna is removing the model. Dictation will not work until it is installed again.",
            ),
            primary: None,
            primary_style: None,
            secondary: None,
            spinner: true,
            badge: None,
        },
        CardState::Waiting { operation } => RenderPlan {
            title: match operation {
                Operation::Install => {
                    gettextrs::gettext("Waiting to install the speech model…")
                }
                Operation::Remove => {
                    gettextrs::gettext("Waiting to remove the speech model…")
                }
            },
            subtitle: gettextrs::gettext(
                "The system may ask you to authenticate. This can take a minute.",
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
        CardState::InstallFailed { message } => RenderPlan {
            title: gettextrs::gettext("Could not install the speech model"),
            subtitle: message.clone(),
            primary: Some(gettextrs::gettext("Retry")),
            primary_style: None,
            secondary: None,
            spinner: false,
            badge: Some("dialog-error-symbolic"),
        },
        CardState::RemoveFailed { message } => RenderPlan {
            title: gettextrs::gettext("Could not remove the speech model"),
            subtitle: message.clone(),
            primary: Some(gettextrs::gettext("Retry")),
            primary_style: None,
            secondary: None,
            spinner: false,
            badge: Some("dialog-error-symbolic"),
        },
        CardState::PollFailed { message } => RenderPlan {
            title: gettextrs::gettext("Could not read the speech model's state"),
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

/// What a row's install or remove request came to, while it is unresolved.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingOperation {
    operation: Operation,
    /// The row's state when the request started. Status that still shows
    /// this state has not seen the request yet and must not replace the
    /// waiting row; a different state is the provider's answer.
    started_from: CardState,
    /// Set when the client's authorization budget elapsed without a reply.
    /// Until this instant the provider may still finish its polkit check, so
    /// the row keeps the operation and sends nothing new.
    unconfirmed_until: Option<Instant>,
}

struct CardRow {
    row: adw::ActionRow,
    spinner: gtk::Spinner,
    badge: gtk::Image,
    primary: gtk::Button,
    secondary: gtk::Button,
    state: CardState,
    pending: Option<PendingOperation>,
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
            pending: None,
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

    /// Take the row for `operation`, unless an earlier request still owns it.
    /// A second click while an authorization is open is a no-op, not a
    /// second privileged request.
    fn begin_operation(&mut self, operation: Operation) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(PendingOperation {
            operation,
            started_from: self.state.clone(),
            unconfirmed_until: None,
        });
        self.render(CardState::Waiting { operation });
        true
    }

    fn mark_unconfirmed(&mut self) {
        if let Some(pending) = self.pending.as_mut() {
            pending.unconfirmed_until = Some(Instant::now() + UNCONFIRMED_GRACE);
        }
    }

    fn clear_operation(&mut self) {
        self.pending = None;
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
    /// One refresh at a time: a second request during a poll joins the
    /// running one instead of interleaving its older answers.
    refreshing: Cell<bool>,
    refresh_again: Cell<bool>,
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
            refreshing: Cell::new(false),
            refresh_again: Cell::new(false),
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
                    CardState::Absent
                        | CardState::InstallFailed { .. }
                        | CardState::PollFailed { .. }
                        | CardState::NotRunning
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
            .any(|row| row.state.busy() || row.pending.is_some())
    }

    /// One refresh at a time. A request that arrives while one is running
    /// sets [`ModelCard::refresh_again`] and returns; the running refresh
    /// repeats, so two answers can never interleave and let an older one
    /// overwrite a newer operation's state.
    async fn refresh(self: &Rc<Self>) {
        if self.refreshing.replace(true) {
            self.refresh_again.set(true);
            return;
        }
        struct Done<'a>(&'a ModelCard);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.refreshing.set(false);
            }
        }
        let _done = Done(self);
        loop {
            self.refresh_again.set(false);
            self.refresh_once().await;
            if !self.refresh_again.replace(false) {
                break;
            }
        }
    }

    async fn refresh_once(self: &Rc<Self>) {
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
                self.abandon_operation(&key);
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
                    self.apply_status(&key, status);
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

    /// A status that still shows the state an operation started from has not
    /// seen that operation yet: it must not replace the waiting row. A
    /// different state is the provider's answer and completes the operation.
    fn apply_status(&self, key: &str, status: ProviderStatus) {
        let new_state = state_of(&status);
        let mut rows = self.rows.borrow_mut();
        let Some(row) = rows.get_mut(key) else {
            return;
        };
        if let Some(pending) = row.pending.clone() {
            if new_state == pending.started_from {
                if pending
                    .unconfirmed_until
                    .is_some_and(|deadline| Instant::now() >= deadline)
                {
                    row.clear_operation();
                    row.render(failed_state(pending.operation, unconfirmed_message()));
                }
                return;
            }
            row.clear_operation();
        }
        row.render(new_state);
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
        // An unconfirmed request whose grace has passed cannot still be
        // authorizing; let a later answer offer the operation again.
        self.expire_unconfirmed(key);
        let state = match error {
            ModelProviderError::Unreachable => {
                // The provider is gone; so is any request it may have held.
                self.abandon_operation(key);
                CardState::NotRunning
            }
            // The provider answered nothing, but a privileged request may
            // still be in flight. Keep it pending (the row's Retry polls,
            // never installs) until status resolves it.
            ModelProviderError::Refused
            | ModelProviderError::Protocol
            | ModelProviderError::Timeout
            | ModelProviderError::Cancelled => CardState::PollFailed {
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

    fn begin_operation(&self, key: &str, operation: Operation) -> bool {
        self.rows
            .borrow_mut()
            .get_mut(key)
            .is_some_and(|row| row.begin_operation(operation))
    }

    fn mark_unconfirmed(&self, key: &str) {
        if let Some(row) = self.rows.borrow_mut().get_mut(key) {
            row.mark_unconfirmed();
        }
    }

    fn clear_operation(&self, key: &str) {
        if let Some(row) = self.rows.borrow_mut().get_mut(key) {
            row.clear_operation();
        }
    }

    fn expire_unconfirmed(&self, key: &str) {
        if let Some(row) = self.rows.borrow_mut().get_mut(key) {
            let expired = row
                .pending
                .as_ref()
                .and_then(|pending| pending.unconfirmed_until)
                .is_some_and(|deadline| Instant::now() >= deadline);
            if expired {
                row.clear_operation();
            }
        }
    }

    /// Drop a pending request because its provider is gone; nothing is left
    /// at the provider to duplicate.
    fn abandon_operation(&self, key: &str) {
        self.clear_operation(key);
    }

    fn pending(&self, key: &str) -> bool {
        self.rows
            .borrow()
            .get(key)
            .is_some_and(|row| row.pending.is_some())
    }

    fn primary_clicked(self: &Rc<Self>, key: &str) {
        match self.state_of_key(key) {
            Some(CardState::Absent | CardState::InstallFailed { .. }) => self.download(key),
            Some(CardState::Ready { .. }) => self.confirm_remove(key),
            Some(CardState::RemoveFailed { .. }) => self.remove(key),
            // A poll failure retries the poll. It must not turn into a
            // privileged request with the model id from a stale answer.
            Some(CardState::PollFailed { .. } | CardState::NotRunning) => {
                self.retry_status(key);
            }
            Some(
                CardState::Checking
                | CardState::Downloading
                | CardState::Installing
                | CardState::Removing
                | CardState::Waiting { .. },
            )
            | None => {}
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

    fn retry_status(self: &Rc<Self>, key: &str) {
        if !self.pending(key) && !key.is_empty() {
            self.set_state(key, CardState::Checking);
        }
        self.refresh_now();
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
        if !self.begin_operation(key, Operation::Install) {
            return;
        }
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
                Ok(ModelDecision::Accepted) => {
                    // Keep the pending operation until a poll reports a
                    // state past `started_from`: a poll that began before
                    // the request can still land with the old state and
                    // must not re-open Download while its follow-up runs.
                    card.refresh().await;
                }
                // The request went out and the provider may still accept it.
                // Keep the row's operation and let status resolve it.
                Ok(ModelDecision::Unconfirmed) => {
                    card.mark_unconfirmed(&state_key);
                    card.refresh_now();
                }
                Err(error) => {
                    card.clear_operation(&state_key);
                    card.set_state(
                        &state_key,
                        failed_state(Operation::Install, error.message()),
                    );
                }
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
        if !self.begin_operation(key, Operation::Remove) {
            return;
        }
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
                Ok(ModelDecision::Accepted) => {
                    // As for an install: an older poll can still carry
                    // `Ready` and must not re-open Remove before status
                    // moves past it.
                    card.refresh().await;
                }
                Ok(ModelDecision::Unconfirmed) => {
                    card.mark_unconfirmed(&state_key);
                    card.refresh_now();
                }
                Err(error) => {
                    card.clear_operation(&state_key);
                    card.set_state(&state_key, failed_state(Operation::Remove, error.message()));
                }
            }
        });
    }

    fn toast(&self, text: &str) {
        self.overlay.add_toast(adw::Toast::new(text));
    }
}

/// The failure the card shows for an operation.
fn failed_state(operation: Operation, message: String) -> CardState {
    match operation {
        Operation::Install => CardState::InstallFailed { message },
        Operation::Remove => CardState::RemoveFailed { message },
    }
}

/// What the row says when the provider never confirmed a request that was
/// sent. It is not presented as a provider failure: the request may still
/// complete, which is why the retry is offered only past the grace period.
fn unconfirmed_message() -> String {
    gettextrs::gettext(
        "The speech model service did not confirm the request. Check the state and try again.",
    )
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
            failure: None,
            models: vec![ProviderModel {
                id: "model-parakeet-int8".into(),
                name: name.into(),
                state,
                bytes,
                message: None,
                failure: None,
            }],
        }
    }

    fn failure_status(failure: ModelFailure, message: &str) -> ProviderStatus {
        ProviderStatus {
            state: ModelState::Error,
            model: Some("model-parakeet-int8".into()),
            engine: None,
            message: Some(message.into()),
            failure: Some(failure),
            models: vec![ProviderModel {
                id: "model-parakeet-int8".into(),
                name: "Parakeet".into(),
                state: ModelState::Error,
                bytes: None,
                message: Some(message.into()),
                failure: Some(failure),
            }],
        }
    }

    #[test]
    fn every_model_state_has_its_card_state() {
        let cases = [
            (ModelState::Absent, CardState::Absent),
            (ModelState::Downloading, CardState::Downloading),
            (ModelState::Installing, CardState::Installing),
            (ModelState::Removing, CardState::Removing),
            (
                ModelState::Ready,
                CardState::Ready {
                    name: "Parakeet".into(),
                    bytes: Some(812_000_000),
                },
            ),
            (
                ModelState::Error,
                CardState::InstallFailed {
                    message: "The snap is not from the store.".into(),
                },
            ),
            (
                ModelState::Unknown,
                CardState::PollFailed {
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

    /// A failed removal is a removal, not an install: the provider's
    /// `remove_failed` keeps its own title and retry.
    #[test]
    fn a_failed_removal_keeps_its_own_meaning() {
        let status = failure_status(ModelFailure::Remove, "snapd refused the removal");
        assert_eq!(
            state_of(&status),
            CardState::RemoveFailed {
                message: "snapd refused the removal".into()
            }
        );
        let install = failure_status(ModelFailure::Install, "snapd refused the install");
        assert!(matches!(
            state_of(&install),
            CardState::InstallFailed { .. }
        ));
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

    /// The design's faces, in words: absent offers a download, each busy
    /// state says which operation it is, ready shows the name and size, and
    /// each failure keeps its own title and retry.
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

        let installing = render_plan(&CardState::Installing);
        assert_eq!(installing.title, "Installing the speech model…");
        assert!(installing.spinner);

        let removing = render_plan(&CardState::Removing);
        assert_eq!(removing.title, "Removing the speech model…");
        assert!(removing.subtitle.contains("will not work"));
        assert!(removing.spinner);

        let waiting = render_plan(&CardState::Waiting {
            operation: Operation::Install,
        });
        assert_eq!(waiting.title, "Waiting to install the speech model…");
        let removing_wait = render_plan(&CardState::Waiting {
            operation: Operation::Remove,
        });
        assert_eq!(removing_wait.title, "Waiting to remove the speech model…");
        assert!(waiting.subtitle.contains("authenticate"));
        assert!(waiting.spinner);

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

        let install_failed = render_plan(&CardState::InstallFailed {
            message: "The snap is not from the store.".into(),
        });
        assert_eq!(install_failed.title, "Could not install the speech model");
        assert_eq!(install_failed.subtitle, "The snap is not from the store.");
        assert_eq!(install_failed.primary.as_deref(), Some("Retry"));

        let remove_failed = render_plan(&CardState::RemoveFailed {
            message: "The removal was refused.".into(),
        });
        assert_eq!(remove_failed.title, "Could not remove the speech model");
        assert_eq!(remove_failed.primary.as_deref(), Some("Retry"));

        let poll_failed = render_plan(&CardState::PollFailed {
            message: "The speech model did not answer in time.".into(),
        });
        assert_eq!(poll_failed.title, "Could not read the speech model's state");
        assert_eq!(poll_failed.primary.as_deref(), Some("Retry"));
        assert!(!poll_failed.spinner);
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
                    Some(CardState::InstallFailed { .. })
                )
            });
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::InstallFailed {
                    message: "The speech model refused the request.".into()
                })
            );
        });
    }

    /// A poll that started before the install answered still carries the
    /// old `Absent`; it must not overwrite the waiting row or make the card
    /// offer a second privileged request.
    #[test]
    fn a_poll_that_started_first_does_not_overwrite_a_pending_install() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            *fake.install_delay.borrow_mut() = Duration::from_millis(250);
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));

            card.primary_clicked(&provider_key());
            pump_until(|| {
                card.state_of_key(&provider_key())
                    == Some(CardState::Waiting {
                        operation: Operation::Install,
                    })
                    && fake.installs.borrow().len() == 1
            });

            // The provider has not accepted yet: status still says absent.
            let calls = fake.status_calls.get();
            card.refresh_now();
            pump_until(|| fake.status_calls.get() > calls);
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::Waiting {
                    operation: Operation::Install,
                }),
                "a pre-acceptance poll overwrote the operation"
            );

            // A second request now would authorize twice.
            card.download(&provider_key());
            assert_eq!(fake.installs.borrow().len(), 1);

            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Ready { .. })
                )
            });
            assert_eq!(fake.installs.borrow().len(), 1);
        });
    }

    /// A status poll that started before the install was accepted still
    /// carries the old `Absent`. Once it resolves after acceptance, it must
    /// not drop the waiting row or re-open Download while the follow-up
    /// poll runs.
    #[test]
    fn an_accepted_install_survives_an_older_absent_poll() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            // A long tick keeps the background poll out of the scenario; the
            // test drives each refresh explicitly.
            let card = test_card_with_tick(
                fake.clone(),
                Tick {
                    busy: Duration::from_secs(60),
                    idle: Duration::from_secs(60),
                },
            );
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));

            // The next status poll snapshots Absent and waits on our gate.
            let (release, gate) = tokio::sync::oneshot::channel();
            *fake.status_gate.borrow_mut() = Some(gate);
            let calls_before = fake.status_calls.get();
            card.refresh_now();
            pump_until(|| {
                fake.status_calls.get() == calls_before + 1 && fake.status_gate.borrow().is_none()
            });

            // The provider accepts but does not advance its status yet.
            *fake.on_install.borrow_mut() = None;
            card.primary_clicked(&provider_key());
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::Waiting {
                    operation: Operation::Install,
                })
            );
            pump_until(|| fake.installs.borrow().len() == 1 && card.refresh_again.get());
            assert!(card.pending(&provider_key()));

            // The pre-install poll resolves after acceptance with the stale
            // Absent; the follow-up poll still sees Absent too. Neither may
            // clear the waiting row.
            release.send(()).expect("release the stale poll");
            pump_until(|| fake.status_calls.get() >= calls_before + 2);
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::Waiting {
                    operation: Operation::Install,
                }),
                "an older Absent poll re-opened Download after acceptance"
            );
            assert!(card.pending(&provider_key()));
            card.download(&provider_key());
            assert_eq!(fake.installs.borrow().len(), 1);

            // Once the provider reports the accepted state, the row moves on.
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
            assert!(!card.pending(&provider_key()));
        });
    }

    /// A request whose reply missed the authorization budget is polled, not
    /// resent: the provider may still accept it after the client stopped
    /// listening.
    #[test]
    fn an_unconfirmed_install_is_polled_not_reinstalled() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            *fake.install_delay.borrow_mut() = Duration::from_millis(50);
            fake.install_decision.set(ModelDecision::Unconfirmed);
            *fake.on_install.borrow_mut() =
                Some(provider_status(ModelState::Downloading, "Parakeet", None));
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));

            card.primary_clicked(&provider_key());
            pump_until(|| fake.installs.borrow().len() == 1);
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Downloading | CardState::Installing)
                )
            });
            // The late acceptance is visible; nothing else was sent.
            assert_eq!(fake.installs.borrow().len(), 1);
            card.download(&provider_key());
            assert_eq!(fake.installs.borrow().len(), 1);
        });
    }

    /// Removing has its own waiting and failure text, and its retry retries
    /// the removal rather than an install.
    #[test]
    fn removal_keeps_its_own_state_and_text() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(
                ModelState::Ready,
                "Parakeet",
                Some(812_000_000),
            ));
            *fake.remove_delay.borrow_mut() = Duration::from_millis(50);
            *fake.on_remove.borrow_mut() =
                Some(provider_status(ModelState::Removing, "Parakeet", None));
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Ready { .. })
                )
            });

            card.remove(&provider_key());
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::Waiting {
                    operation: Operation::Remove,
                })
            );
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::Removing)
                )
            });
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));
            assert_eq!(fake.removals.borrow().as_slice(), ["model-parakeet-int8"]);

            // A refused removal says so, and its Retry asks to remove again.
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
            fake.refuse_removes.set(true);
            card.remove(&provider_key());
            pump_until(|| {
                matches!(
                    card.state_of_key(&provider_key()),
                    Some(CardState::RemoveFailed { .. })
                )
            });
            let failures = fake.removals.borrow().len();
            fake.refuse_removes.set(false);
            card.primary_clicked(&provider_key());
            pump_until(|| fake.removals.borrow().len() == failures + 1);
            assert!(
                fake.installs.borrow().is_empty(),
                "a removal retry must not install"
            );
        });
    }

    /// A poll failure's Retry polls again. It never starts a privileged
    /// request, even though the last good answer still names a model.
    #[test]
    fn a_poll_failure_retries_status_and_never_installs() {
        crate::ui::on_gtk_thread(|| {
            let fake = Rc::new(FakeProvider::default());
            fake.set_status(provider_status(ModelState::Absent, "Parakeet", None));
            let card = test_card(fake.clone());
            card.refresh_now();
            pump_until(|| card.state_of_key(&provider_key()) == Some(CardState::Absent));

            for _ in 0..FAILURES_BEFORE_NOT_RUNNING {
                card.poll_failed(&provider_key(), ModelProviderError::Timeout);
            }
            assert!(matches!(
                card.state_of_key(&provider_key()),
                Some(CardState::PollFailed { .. })
            ));
            let calls = fake.status_calls.get();
            card.primary_clicked(&provider_key());
            pump_until(|| fake.status_calls.get() > calls);
            assert_eq!(
                card.state_of_key(&provider_key()),
                Some(CardState::Absent),
                "the retry reads the state again"
            );
            assert!(
                fake.installs.borrow().is_empty(),
                "a poll retry must never install"
            );
        });
    }

    fn provider_key() -> String {
        "/share/provider".to_owned()
    }

    fn test_card(fake: Rc<FakeProvider>) -> Rc<ModelCard> {
        test_card_with_tick(
            fake,
            Tick {
                busy: Duration::from_millis(10),
                idle: Duration::from_millis(10),
            },
        )
    }

    fn test_card_with_tick(fake: Rc<FakeProvider>, tick: Tick) -> Rc<ModelCard> {
        let overlay = adw::ToastOverlay::new();
        let window = gtk::Window::new();
        ModelCard::with_tick(fake, &overlay, &window, CancellationToken::new(), tick)
    }

    fn pump_until(condition: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() && Instant::now() < deadline {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(condition(), "the card never reached the expected state");
    }

    /// The provider the card talks to: scripted answers, a settable delay
    /// before an acceptance (the time a person spends at polkit), and the
    /// state it moves to once it acts.
    struct FakeProvider {
        status: StdRefCell<Option<ProviderStatus>>,
        installs: StdRefCell<Vec<String>>,
        removals: StdRefCell<Vec<String>>,
        install_delay: StdRefCell<Duration>,
        remove_delay: StdRefCell<Duration>,
        install_decision: Cell<ModelDecision>,
        on_install: StdRefCell<Option<ProviderStatus>>,
        on_remove: StdRefCell<Option<ProviderStatus>>,
        refuse_installs: Cell<bool>,
        refuse_removes: Cell<bool>,
        status_failures: Cell<u32>,
        status_calls: Cell<u32>,
        /// One status poll that snapshots its answer and waits for release,
        /// so a test can resolve it after an operation changes the state.
        status_gate: StdRefCell<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    impl Default for FakeProvider {
        fn default() -> Self {
            Self {
                status: StdRefCell::new(None),
                installs: StdRefCell::new(Vec::new()),
                removals: StdRefCell::new(Vec::new()),
                install_delay: StdRefCell::new(Duration::ZERO),
                remove_delay: StdRefCell::new(Duration::ZERO),
                install_decision: Cell::new(ModelDecision::Accepted),
                on_install: StdRefCell::new(Some(provider_status(
                    ModelState::Ready,
                    "Parakeet",
                    Some(812_000_000),
                ))),
                on_remove: StdRefCell::new(Some(provider_status(
                    ModelState::Absent,
                    "Parakeet",
                    None,
                ))),
                refuse_installs: Cell::new(false),
                refuse_removes: Cell::new(false),
                status_failures: Cell::new(0),
                status_calls: Cell::new(0),
                status_gate: StdRefCell::new(None),
            }
        }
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
            self.status_calls.set(self.status_calls.get() + 1);
            if self.status_failures.get() > 0 {
                self.status_failures.set(self.status_failures.get() - 1);
                return Err(ModelProviderError::Timeout);
            }
            let snapshot = self.status.borrow().clone();
            let gate = self.status_gate.borrow_mut().take();
            if let Some(gate) = gate {
                if gate.await.is_err() {
                    return Err(ModelProviderError::Timeout);
                }
            }
            snapshot.ok_or(ModelProviderError::Unreachable)
        }

        async fn install(
            &self,
            _provider: &ProviderRef,
            model: &str,
            _cancellation: CancellationToken,
        ) -> Result<ModelDecision, ModelProviderError> {
            if self.refuse_installs.get() {
                return Err(ModelProviderError::Refused);
            }
            self.installs.borrow_mut().push(model.to_owned());
            let delay = *self.install_delay.borrow();
            glib::timeout_future(delay).await;
            if let Some(status) = self.on_install.borrow_mut().take() {
                self.set_status(status);
            }
            Ok(self.install_decision.get())
        }

        async fn remove(
            &self,
            _provider: &ProviderRef,
            model: &str,
            _cancellation: CancellationToken,
        ) -> Result<ModelDecision, ModelProviderError> {
            if self.refuse_removes.get() {
                return Err(ModelProviderError::Refused);
            }
            self.removals.borrow_mut().push(model.to_owned());
            let delay = *self.remove_delay.borrow();
            glib::timeout_future(delay).await;
            if let Some(status) = self.on_remove.borrow_mut().take() {
                self.set_status(status);
            }
            Ok(ModelDecision::Accepted)
        }
    }
}
