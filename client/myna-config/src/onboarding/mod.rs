//! What a machine is missing before dictation works, and the three-step flow
//! that fixes it.
//!
//! GTK-independent so it can be exercised headlessly. The rules here decide
//! *what* is missing, which of it the flow waits for, and when it moves on;
//! the strings the user reads live in `onboarding_ui`.

use myna_platform::components::{Blocker, ComponentStatus};

use crate::diagnostics::InstalledSnap;

/// The client snap.
pub const MYNA_SNAP: &str = "myna";

/// The GNOME Shell extension, as the myna-config deb (and Ubuntu's
/// `gnome-shell-ubuntu-extensions` on Stonking) ships it.
pub const SHELL_EXTENSION_UUID: &str = "myna-shell@canonical.com";

/// One thing onboarding checks for, in the order the component step lists
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ComponentId {
    /// snapd's `experimental.user-daemons`, without which snapd refuses to
    /// install or refresh Myna.
    UserDaemons,
    /// The dictation client itself.
    Myna,
    /// A speech-to-text backend with its model.
    Model,
    /// The desktop's input method, where Myna needs it set up (`IBus`: on Xfce
    /// through im-config, on Plasma as `KWin`'s input method).
    /// Not listed on a desktop that brings its own.
    InputMethod,
    /// What hosts the dictation indicator: GNOME's Shell extension, Xfce's
    /// autostarted HUD. Dictation works without it, falling back to desktop
    /// notifications.
    StatusSurface,
}

impl ComponentId {
    pub const ALL: [Self; 5] = [
        Self::UserDaemons,
        Self::Myna,
        Self::Model,
        Self::InputMethod,
        Self::StatusSurface,
    ];

    /// Whether dictation needs it. Only these gate the component step and
    /// open the wizard at startup. The desktop's pieces do not, bar an input
    /// method nothing can be typed through (`Component::blocks`).
    pub const fn required(self) -> bool {
        !self.is_desktop()
    }

    /// Whether the desktop provides it, through `myna_platform`'s
    /// `Components`, rather than snapd.
    pub const fn is_desktop(self) -> bool {
        matches!(self, Self::InputMethod | Self::StatusSurface)
    }
}

/// Where one component stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentState {
    Satisfied,
    /// Done as far as the wizard goes, and takes effect at the next login.
    AfterRelogin,
    /// Missing, and the wizard can install or turn it on.
    Missing,
    /// Missing, and out of the wizard's reach.
    Unavailable(Unavailable),
}

/// Why a component is out of the wizard's reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// Nothing on this system provides it.
    NotInstalled,
    /// Hidden by a copy in the user's data dir, which gnome-shell loads
    /// first; a re-login does not help, removing that copy does.
    Shadowed,
    /// The user turned off what runs it (the Extensions app's switch).
    TurnedOff,
    /// It ran and failed.
    Failed,
    /// It does not support the running desktop, or the user chose something
    /// it cannot work with.
    Incompatible,
    /// The administrator does not let the user enable it.
    Locked,
}

impl Unavailable {
    fn of(status: ComponentStatus) -> Option<Self> {
        match status {
            ComponentStatus::Blocked(Blocker::Shadowed) => Some(Self::Shadowed),
            ComponentStatus::Blocked(Blocker::TurnedOff) => Some(Self::TurnedOff),
            ComponentStatus::Blocked(Blocker::Incompatible) => Some(Self::Incompatible),
            ComponentStatus::Blocked(Blocker::Locked) => Some(Self::Locked),
            ComponentStatus::Failed => Some(Self::Failed),
            ComponentStatus::Unavailable => Some(Self::NotInstalled),
            ComponentStatus::Active
            | ComponentStatus::ActiveAfterRelogin
            | ComponentStatus::Inactive
            | ComponentStatus::NeedsRelogin => None,
        }
    }
}

impl ComponentState {
    /// A desktop component's status as the wizard reads it: what it can turn
    /// on is missing, what is set for the next login is done.
    fn of(status: ComponentStatus) -> Self {
        match status {
            ComponentStatus::Active => Self::Satisfied,
            ComponentStatus::ActiveAfterRelogin => Self::AfterRelogin,
            ComponentStatus::Inactive | ComponentStatus::NeedsRelogin => Self::Missing,
            blocked @ (ComponentStatus::Blocked(_)
            | ComponentStatus::Failed
            | ComponentStatus::Unavailable) => {
                Self::Unavailable(Unavailable::of(blocked).unwrap_or(Unavailable::NotInstalled))
            }
        }
    }
}

/// One assessed component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Component {
    pub id: ComponentId,
    pub state: ComponentState,
}

impl Component {
    /// Whether dictation cannot work while this stands. A desktop's pieces
    /// do not, but for an input method Myna cannot type through: not set up,
    /// not installed, or another one in its place.
    pub fn blocks(&self) -> bool {
        (self.id.required() && !self.satisfied()) || self.lacks_input_method()
    }

    fn lacks_input_method(self) -> bool {
        self.id == ComponentId::InputMethod
            && matches!(
                self.state,
                ComponentState::Missing
                    | ComponentState::Unavailable(
                        Unavailable::NotInstalled | Unavailable::Incompatible
                    )
            )
    }

    pub fn satisfied(&self) -> bool {
        matches!(
            self.state,
            ComponentState::Satisfied | ComponentState::AfterRelogin
        )
    }
}

mod extension;
mod offer;
#[cfg(test)]
mod tests;

pub use self::extension::{
    ExtensionCopies, ExtensionCopy, ExtensionInfo, ExtensionListing, ExtensionReport, ExtensionRun,
    extension_state,
};
pub(crate) use self::offer::is_model_component;
pub use self::offer::{
    ModelOffer, family_offer, model_offer, seed_spoken_language, spoken_language,
};
use crate::downloads::{DownloadSize, Downloads};

/// The observations onboarding is assessed from. `backend_discovered` is
/// discovery's answer, not a name match on the snap inventory: which snaps are
/// backends is a property of the interfaces they publish.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Machine {
    pub user_daemons: bool,
    pub myna_installed: bool,
    pub backend_discovered: bool,
    /// What hosts the indicator; absent where the desktop has none.
    pub status_surface: ComponentStatus,
    /// The input method, for a desktop that needs it set up; `None` where it
    /// is not Myna's to set up.
    pub input_method: Option<ComponentStatus>,
}

impl Machine {
    /// The snap observations; the rest defaults to absent.
    pub fn new(installed_snaps: &[InstalledSnap], backends_discovered: usize) -> Self {
        Self {
            myna_installed: installed_snaps.iter().any(|snap| snap.name == MYNA_SNAP),
            backend_discovered: backends_discovered > 0,
            ..Self::default()
        }
    }
}

/// Assess every component, in [`ComponentId::ALL`]'s order; the input
/// method only where the desktop needs it.
pub fn assess(machine: Machine) -> Vec<Component> {
    let installed = |satisfied: bool| {
        if satisfied {
            ComponentState::Satisfied
        } else {
            ComponentState::Missing
        }
    };
    ComponentId::ALL
        .into_iter()
        .filter_map(|id| {
            let state = match id {
                ComponentId::UserDaemons => installed(machine.user_daemons),
                ComponentId::Myna => installed(machine.myna_installed),
                ComponentId::Model => installed(machine.backend_discovered),
                ComponentId::InputMethod => ComponentState::of(machine.input_method?),
                ComponentId::StatusSurface => ComponentState::of(machine.status_surface),
            };
            Some(Component { id, state })
        })
        .collect()
}

/// The components as the step shows them while snapd installs `installing`:
/// missing until its change is done, whatever a read found half-way through
/// it. A backend's slot is published before its install has fetched the
/// model.
pub fn while_installing(components: &[Component], installing: &[ComponentId]) -> Vec<Component> {
    components
        .iter()
        .map(|component| Component {
            state: if installing.contains(&component.id) {
                ComponentState::Missing
            } else {
                component.state
            },
            ..*component
        })
        .collect()
}

/// What installing `id`, a snap of `offer`'s or Myna's, downloads; none
/// until the store has said.
pub fn download(
    id: ComponentId,
    offer: &ModelOffer,
    downloads: &Downloads,
) -> Option<DownloadSize> {
    match id {
        ComponentId::Model => offer.size,
        ComponentId::Myna => downloads.snap(MYNA_SNAP),
        ComponentId::UserDaemons | ComponentId::InputMethod | ComponentId::StatusSurface => None,
    }
}

/// The snap a row's Install button installs; the flag and the extension are
/// not snaps.
pub fn installs(id: ComponentId, offer: &ModelOffer) -> Option<&'static str> {
    match id {
        ComponentId::Myna => Some(MYNA_SNAP),
        ComponentId::Model => Some(offer.snap()),
        ComponentId::UserDaemons | ComponentId::InputMethod | ComponentId::StatusSurface => None,
    }
}

/// Whether a required component is missing: what opens the wizard at
/// startup and holds its component step.
pub fn needs_onboarding(components: &[Component]) -> bool {
    components.iter().any(Component::blocks)
}

/// Whether an input method in this state holds the wizard and keeps
/// Diagnostics from reading ready: nothing can be typed through it.
pub fn input_method_holds(status: ComponentStatus) -> bool {
    Component {
        id: ComponentId::InputMethod,
        state: ComponentState::of(status),
    }
    .lacks_input_method()
}

/// Why the desktop's input method holds the wizard, if it does: not
/// installed, or another one in its place. The wizard can change neither, and
/// nothing can be typed until the user does.
pub fn input_method_blocker(components: &[Component]) -> Option<Unavailable> {
    components
        .iter()
        .filter(|component| component.lacks_input_method())
        .find_map(|component| {
            if let ComponentState::Unavailable(why) = component.state {
                Some(why)
            } else {
                None
            }
        })
}

/// What the component step's one button installs, in order: each missing
/// component the wizard can install or turn on. The flag leads, since snapd
/// refuses Myna without it; an extension out of the wizard's reach is not
/// in it, and holds nothing.
pub fn install_plan(components: &[Component]) -> Vec<ComponentId> {
    components
        .iter()
        .filter(|component| component.state == ComponentState::Missing)
        .map(|component| component.id)
        .collect()
}

/// The next step of a run that has taken `done`: a step that succeeded is
/// not retried when a read does not show it yet.
pub fn next_install(components: &[Component], done: &[ComponentId]) -> Option<ComponentId> {
    install_plan(components)
        .into_iter()
        .find(|id| !done.contains(id))
}

/// The steps of a run that one privileged set-up takes together: the flag
/// and the snaps still missing. As the user, snapd authorizes the flag, the
/// installs and the connect after them as three polkit actions, so up to
/// three prompts; the set-up asks once. Empty once only the desktop's pieces, which
/// need no authorization, are left.
pub fn set_up_steps(components: &[Component], done: &[ComponentId]) -> Vec<ComponentId> {
    if next_install(components, done).is_none_or(ComponentId::is_desktop) {
        return Vec::new();
    }
    install_plan(components)
        .into_iter()
        .filter(|id| !done.contains(id) && !id.is_desktop())
        .collect()
}

/// What the set-up of `steps` asks of snapd: the flag when it is missing,
/// each missing snap, and, with the model among them, Myna's backend plug
/// connected to it, so dictation never waits on snapd's auto-connect.
pub fn set_up_plan(steps: &[ComponentId], offer: &ModelOffer) -> crate::ports::SetUpPlan {
    crate::ports::SetUpPlan {
        flag: steps.contains(&ComponentId::UserDaemons),
        installs: steps
            .iter()
            .filter_map(|id| {
                installs(*id, offer).map(|snap| {
                    if *id == ComponentId::Model {
                        offer.install_target()
                    } else {
                        snap.to_owned()
                    }
                })
            })
            .collect(),
        connect: steps
            .contains(&ComponentId::Model)
            .then(|| offer.snap().to_owned()),
    }
}

/// The step a failed set-up's report names: the install whose `snap
/// install` failed, the model for its connect, else the flag.
pub fn failed_set_up_step(step: Option<&crate::ports::FailedStep>) -> ComponentId {
    let Some(crate::ports::FailedStep::Command { arguments, .. }) = step else {
        return ComponentId::UserDaemons;
    };
    match arguments.first().map(String::as_str) {
        Some("install") if arguments.last().map(String::as_str) == Some(MYNA_SNAP) => {
            ComponentId::Myna
        }
        Some("install" | "connect") => ComponentId::Model,
        _ => ComponentId::UserDaemons,
    }
}

/// What the button's run downloads: the snaps still missing. None while the
/// store has not said it of every one.
pub fn remaining_download(
    components: &[Component],
    offer: &ModelOffer,
    downloads: &Downloads,
) -> Option<DownloadSize> {
    install_plan(components)
        .iter()
        .filter(|id| installs(**id, offer).is_some())
        .map(|id| download(*id, offer, downloads))
        .try_fold(DownloadSize::Exact(0), |sum, size| Some(sum.and(size?)))
}

/// What the component step's button shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallView {
    /// Install what is missing.
    Offer,
    /// Installing or turning on this component.
    Installing(ComponentId),
    /// Nothing left that the wizard can install, yet something required is
    /// missing: only the user can fix it.
    Blocked,
    /// Nothing left that the wizard can install.
    Installed,
}

pub fn install_view(components: &[Component], installing: Option<ComponentId>) -> InstallView {
    match installing {
        Some(id) => InstallView::Installing(id),
        None if settled(components) => InstallView::Installed,
        None if install_plan(components).is_empty() => InstallView::Blocked,
        None => InstallView::Offer,
    }
}

/// Whether nothing the wizard can install is missing.
pub fn settled(components: &[Component]) -> bool {
    !needs_onboarding(components) && install_plan(components).is_empty()
}

/// Whether a desktop component waits only for the user to log out and back
/// in.
pub fn relogin_pending(components: &[Component]) -> bool {
    components.iter().any(|component| {
        component.id.is_desktop() && component.state == ComponentState::AfterRelogin
    })
}

/// What waits for the next login, so what will not work until then can be
/// said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The input method: Myna cannot type the words into other applications.
    pub typing: bool,
    /// The status surface: no captions overlay and no dictation indicator.
    pub indicator: bool,
}

impl Waiting {
    /// What the components wait for, or `None` when nothing waits.
    pub fn of(components: &[Component]) -> Option<Self> {
        let waits = |id| {
            components
                .iter()
                .any(|c| c.id == id && c.state == ComponentState::AfterRelogin)
        };
        let waiting = Self {
            typing: waits(ComponentId::InputMethod),
            indicator: waits(ComponentId::StatusSurface),
        };
        (waiting.typing || waiting.indicator).then_some(waiting)
    }

    /// The log out in few words, for a banner that truncates.
    pub fn headline(self) -> String {
        let gettext = gettextrs::gettext;
        match (self.typing, self.indicator) {
            (true, true) => gettext("Log out and back in to finish setting up"),
            (true, false) => gettext("Log out and back in to type your words into other apps"),
            _ => gettext("Log out and back in to finish setting up captions"),
        }
    }

    /// One sentence: the log out and what stays off until it.
    pub fn sentence(self) -> String {
        let gettext = gettextrs::gettext;
        match (self.typing, self.indicator) {
            (true, true) => gettext(
                "Log out and back in to finish setting up: until then Myna cannot type your words into other apps, and captions and the dictation indicator do not show.",
            ),
            (true, false) => gettext(
                "Log out and back in to finish setting up: until then Myna cannot type your words into other apps.",
            ),
            _ => gettext(
                "Log out and back in to finish setting up: until then captions and the dictation indicator do not show.",
            ),
        }
    }
}

/// Whether snapd's `experimental.user-daemons` flag is on.
pub fn flag_enabled(components: &[Component]) -> bool {
    components
        .iter()
        .any(|component| component.id == ComponentId::UserDaemons && component.satisfied())
}

/// The wizard's steps, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Welcome,
    Components,
    Shortcut,
}

impl Step {
    pub const fn first() -> Self {
        Self::Welcome
    }

    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Components),
            Self::Components => Some(Self::Shortcut),
            Self::Shortcut => None,
        }
    }
}

/// Whether the step's forward button is sensitive. Only the component step
/// gates, and only on the required components: the extension is optional.
pub fn can_advance(step: Step, components: &[Component]) -> bool {
    match step {
        Step::Welcome | Step::Shortcut => true,
        Step::Components => !needs_onboarding(components),
    }
}

/// Whether the footer's Next or Done is the step's main action, styled as
/// suggested: always on the welcome, once nothing required is missing on the
/// component step, and on the last step once a key is bound, since setting
/// one up leads until then.
pub fn forward_leads(step: Step, components: &[Component], needs_key: bool) -> bool {
    match step {
        Step::Shortcut => !needs_key,
        Step::Welcome | Step::Components => can_advance(step, components),
    }
}

/// Whether the step re-reads the machine on its own. The component step does
/// while something required is missing: the user installs in another window,
/// which the wizard may never lose focus to.
pub fn polls(step: Step, components: &[Component]) -> bool {
    step == Step::Components && needs_onboarding(components)
}

/// Whether a re-assessment found the last missing component the moment the
/// component step moves on by itself. Arriving with everything installed is
/// not one, so a re-run of the wizard does not rush past it. Nor is enabling
/// the extension when only it was missing: an instant answer, not a download
/// the user may have looked away from. An extension out of reach is skipped
/// silently, so it holds nothing. This judges re-assessments only: the
/// button's own run moves on whenever it ends with nothing left, an enabled
/// extension included, since the user asked for that run.
pub fn completes(before: &[Component], after: &[Component]) -> bool {
    let other_missing = before
        .iter()
        .any(|component| !component.id.is_desktop() && !component.satisfied());
    other_missing && settled(after)
}
