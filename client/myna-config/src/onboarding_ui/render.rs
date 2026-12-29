use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::shortcut_ui::set_class;
use crate::ui;
use myna_control::active_backend::SetupStage;
use myna_control::activity::ApplyProgress;
use myna_control::downloads::DownloadSize;
use myna_control::install_progress::{Phase, Progress};
use myna_control::onboarding::{
    Component, ComponentId, InstallView, Step, Unavailable, Waiting, can_advance, forward_leads,
    input_method_blocker, install_view, needs_onboarding, polls, remaining_download,
};

use super::{Install, OnboardingUi};

impl OnboardingUi {
    pub(super) fn render(self: &Rc<Self>) {
        let step = self.step.get();
        let components = self.shown();

        self.window.set_title(Some(&step_title(step)));
        // Setting up restarts the daemon; leaving mid-way would strand it.
        // Before the spinner shows the arrow stays: hiding it for a
        // fraction of a second flashed it.
        let setting_up = step == Step::Components && self.busy.get() && self.setup_slow.get();
        // A model downloading is stopped with Cancel, not left behind a Back
        // that shows nothing of it.
        let installing = self.running.get()
            || self
                .installs
                .borrow()
                .values()
                .any(|install| matches!(install, Install::Running(_)));
        if let Some(page) = self.window.navigation().visible_page() {
            page.set_can_pop(!(setting_up || (step == Step::Components && installing)));
        }

        // An insensitive button drops the window's focus, and a screen reader
        // then says nothing, so a finished run hands it to Next.
        let install = self.components_page.install_button();
        let install_focused =
            GtkWindowExt::focus(&self.window).as_ref() == Some(install.upcast_ref());
        self.render_components(&components, setting_up);
        let waiting = Waiting::of(&components);
        self.shortcut_page
            .relogin_box()
            .set_visible(waiting.is_some());
        if let Some(waiting) = waiting {
            self.shortcut_page
                .relogin_note()
                .set_property("label", waiting.sentence());
        }
        let forward = self.window.forward_button();
        if step.next().is_some() {
            forward.set_label(&gettextrs::gettext("Next"));
            forward.update_property(&[gtk::accessible::Property::Description(
                &gettextrs::gettext("Continue to the next onboarding step."),
            )]);
        } else {
            forward.set_label(&gettextrs::gettext("Done"));
            forward.update_property(&[gtk::accessible::Property::Description(
                &gettextrs::gettext("Close Myna Settings."),
            )]);
        }
        let held = match step {
            Step::Components => self.busy.get() || self.running.get(),
            // Done under a capture in place would drop the key half chosen.
            Step::Shortcut => self.shortcut.capturing(),
            Step::Welcome => false,
        };
        set_class(
            &forward,
            "suggested-action",
            !held && forward_leads(step, &components, self.shortcut.needs_key()),
        );
        forward.set_sensitive(!held && can_advance(step, &components));
        if install_focused && !install.is_sensitive() && forward.is_sensitive() {
            forward.grab_focus();
        }
        self.watch(!self.busy.get() && !self.running.get() && polls(step, &components));
        // Going back during the pause stays back.
        if step != Step::Components
            && let Some(beat) = self.beat.take()
        {
            beat.remove();
        }
    }

    /// The one button, as the last assessment and what is installing make
    /// it, and the line under it: what installing downloads, what is under
    /// way, or how setting up went.
    fn render_components(&self, components: &[Component], setting_up: bool) {
        let page = &self.components_page;
        let progress = self.in_progress();
        let view = install_view(components, progress.map(|(id, _)| id));
        let offer = view == InstallView::Offer;
        page.show_install_label(match view {
            // Nothing to click when blocked: the line below says what to do.
            InstallView::Offer | InstallView::Blocked => "offer",
            InstallView::Installing(_) => "installing",
            InstallView::Installed => "installed",
        });
        let button = page.install_button();
        button.set_visible(view != InstallView::Blocked);
        let held = install_button_held(self.running.get(), self.busy.get());
        // Held, the button stays sensitive so it keeps the window's focus, but
        // takes no input and is dimmed as an insensitive one is; `install_all`
        // already refuses a second run.
        let model = self.offer();
        button.set_sensitive((offer && model.is_some() && !self.busy.get()) || held);
        button.set_can_target(!held);
        set_class(&button, "dim-label", held);
        // Next leads once nothing required is missing; insensitive, the
        // accent would only read as a faded call to act.
        set_class(
            &button,
            "suggested-action",
            offer && needs_onboarding(components),
        );
        let stage = self.stage.borrow();
        let install_failure = self
            .install_failure
            .borrow()
            .clone()
            .filter(|_| needs_onboarding(components));
        let failed = self.setup_failed.get() && !self.busy.get() && !needs_onboarding(components);
        let busy = match (&*stage, progress) {
            (Some(stage), _) if setting_up => Some((stage_text(stage), stage_text(stage), None)),
            (_, Some((id, progress))) => {
                let bytes = model.map_or(0, |offer| self.expected(id, &offer));
                let text = if self.cancelling.get() {
                    gettextrs::gettext("Cancelling the install…")
                } else {
                    step_text(id, progress, bytes)
                };
                Some((
                    component_step_name(id),
                    text,
                    Some(f64::from(progress.percent) / 100.0),
                ))
            }
            _ => None,
        };
        // Only an install snapd runs can be stopped: not the prompt before
        // it, nor the steps after it.
        let stoppable = !setting_up
            && progress.is_some_and(|(id, _)| {
                matches!(self.installs.borrow().get(&id), Some(Install::Running(_)))
            });
        page.show_cancel(stoppable, !self.cancelling.get());
        let input_method = input_method_blocker(components).filter(|_| !self.busy.get());
        let size = match model.filter(|_| offer) {
            Some(model) => match remaining_download(components, &model, &self.downloads.borrow()) {
                Some(DownloadSize::Exact(0)) => String::new(),
                size => size_text(size),
            },
            None => String::new(),
        };
        // The button has the window's focus while the run goes, and a screen
        // reader speaks a change to the focused control but not to a label
        // beside it. So its description is the step, without the percentage,
        // which would be read at every tick; with nothing running it is the
        // download size.
        page.describe_install(install_description(
            busy.as_ref().map(|(step, _, _)| step.as_str()),
            &size,
        ));
        let note = if input_method == Some(Unavailable::Incompatible) {
            gettextrs::gettext(
                "Another input method is in use, and Dictation types through IBus or Fcitx 5. Choose one of them in the system settings.",
            )
        } else if input_method.is_some() && myna_platform_linux::components::host::sandboxed() {
            gettextrs::gettext(
                "Dictation needs IBus running on your computer, outside this app. Start it there, then log out and back in.",
            )
        } else if input_method.is_some() {
            gettextrs::gettext(
                "The input method IBus is not installed. Install the “ibus” package, then log out and back in.",
            )
        } else if let Some(failure) = install_failure.clone() {
            failure
        } else if failed {
            gettextrs::gettext("Dictation is not set up yet. Select Next to try again.")
        } else if needs_onboarding(components) && self.problem.borrow().is_some() {
            gettextrs::gettext("Setup status unavailable. The log has the details.")
        } else {
            size
        };
        page.show_status(match &busy {
            Some((_, text, Some(fraction))) => ui::ComponentsStatus::Installing(text, *fraction),
            Some((_, text, None)) => ui::ComponentsStatus::Busy(text),
            None if failed || input_method.is_some() || install_failure.is_some() => {
                ui::ComponentsStatus::Warning(&note)
            }
            None if note.is_empty() => ui::ComponentsStatus::Hidden,
            None => ui::ComponentsStatus::Note(&note),
        });
    }

    /// A toast rather than a dialog: setting up may have started by itself,
    /// and the step stays usable, Next retrying.
    pub(super) fn announce_setup_failure(&self, message: String) {
        let heading = gettextrs::gettext("Could not set up Dictation");
        self.toast_report(heading.clone(), heading, message);
    }
}

/// What a step of the button's run is called, as the line under the button
/// says it beside the spinner, and as a screen reader hears it.
fn component_step_name(id: ComponentId) -> String {
    match id {
        ComponentId::UserServices => gettextrs::gettext("Enabling user daemons support"),
        ComponentId::Client => gettextrs::gettext("Installing Dictation app"),
        ComponentId::Model => gettextrs::gettext("Installing speech-to-text model"),
        ComponentId::InputMethod => gettextrs::gettext("Setting up the input method"),
        ComponentId::StatusSurface => gettextrs::gettext("Setting up the dictation indicator"),
    }
}

/// A step of the run as the line under the button says it: by name, its
/// download size while it fetches, its percentage once bytes arrive, and
/// that it waits for the store when none has for a while. `bytes` is what
/// the step is expected to download.
fn step_text(id: ComponentId, progress: Progress, bytes: u64) -> String {
    let percent = |step: String| {
        // TRANSLATORS: {step} is what is installing, such as "Installing speech-to-text model", and {percent} how much of its download has arrived.
        let frame = gettextrs::gettext("{step} ({percent}%)");
        frame
            .replace("{step}", &step)
            .replace("{percent}", &progress.percent.to_string())
    };
    match (id, progress.phase) {
        (ComponentId::Model, Phase::Downloading { .. }) if bytes > 0 => {
            // TRANSLATORS: {size} is a download size, such as "740 MB".
            let step = gettextrs::gettext("Downloading speech-to-text model, {size}")
                .replace("{size}", &download_size(bytes));
            percent(step)
        }
        (ComponentId::Model, Phase::Waiting { .. }) => {
            gettextrs::gettext("Waiting for the store to send the speech-to-text model")
        }
        (ComponentId::Client, Phase::Waiting { .. }) => {
            gettextrs::gettext("Waiting for the store to send the Dictation app")
        }
        (ComponentId::Model | ComponentId::Client, Phase::Stuck { .. }) => gettextrs::gettext(
            "Still waiting for the store. Check your internet connection: the install resumes when it answers.",
        ),
        (_, Phase::Silent) => {
            // TRANSLATORS: {step} is what is installing, such as "Installing speech-to-text model".
            gettextrs::gettext("{step}: the snap service is not answering")
                .replace("{step}", &component_step_name(id))
        }
        (_, Phase::Downloading { .. }) => percent(component_step_name(id)),
        _ => component_step_name(id),
    }
}

/// The toast's heading when a step of the run fails.
pub(super) fn install_failed(id: ComponentId) -> String {
    match id {
        ComponentId::UserServices => gettextrs::gettext("Could not let Myna run in the background"),
        ComponentId::Client => gettextrs::gettext("Installing the Dictation app failed"),
        ComponentId::Model => gettextrs::gettext("Installing the speech-to-text model failed"),
        ComponentId::InputMethod => gettextrs::gettext("Setting up the input method failed"),
        ComponentId::StatusSurface => {
            gettextrs::gettext("Setting up the dictation indicator failed")
        }
    }
}

/// A download size, or that the store has not said it: never nothing, so a
/// page keeps its place when the answer comes.
pub(crate) fn size_text(size: Option<DownloadSize>) -> String {
    match size {
        Some(DownloadSize::Exact(bytes)) => download_size(bytes),
        Some(DownloadSize::UpTo(bytes)) => {
            // TRANSLATORS: {size} is a download size, such as "4.2 GB".
            let frame = gettextrs::gettext("Up to {size}");
            frame.replace("{size}", &download_size(bytes))
        }
        None => gettextrs::gettext("Download size not known yet"),
    }
}

/// A download's size as the rows show it: in whole megabytes from 100 MB to
/// 1 GB, where a decimal only adds noise.
pub(crate) fn download_size(bytes: u64) -> String {
    if !(100_000_000..999_500_000).contains(&bytes) {
        return glib::format_size(bytes).to_string();
    }
    // TRANSLATORS: a download size in megabytes, such as "776 MB"; the space is a no-break space.
    gettextrs::gettext("{megabytes} MB")
        .replace("{megabytes}", &((bytes + 500_000) / 1_000_000).to_string())
}

/// A stage as the line under the button says it, beside the spinner, in the
/// install steps' words and, like them, without an ellipsis.
pub(super) fn stage_text(stage: &SetupStage) -> String {
    match stage {
        SetupStage::Checking => gettextrs::gettext("Checking the installation"),
        SetupStage::Waiting(progress @ ApplyProgress::Download { .. }) => {
            crate::backend_ui::apply_progress_text(progress)
        }
        SetupStage::Waiting(ApplyProgress::Change { .. }) => {
            gettextrs::gettext("Waiting for other software changes to finish")
        }
        SetupStage::Connecting(_) => gettextrs::gettext("Setting up speech-to-text model"),
        SetupStage::Restarting => gettextrs::gettext("Starting dictation"),
    }
}

/// A stage as the log says it: a download once, not at every byte count.
pub(super) fn stage_log(stage: &SetupStage) -> String {
    match stage {
        SetupStage::Checking => "checking the connections and snapd".to_owned(),
        SetupStage::Waiting(ApplyProgress::Download { name, total, .. }) => {
            format!(
                "waiting for snapd to download {name} ({})",
                glib::format_size(*total)
            )
        }
        SetupStage::Waiting(ApplyProgress::Change { summary }) => {
            format!("waiting for snapd: {summary}")
        }
        SetupStage::Connecting(snap) => format!("connecting myna:backend to {snap}"),
        SetupStage::Restarting => "restarting snap.myna.myna.service".to_owned(),
    }
}

pub(super) fn step_name(step: Step) -> &'static str {
    match step {
        Step::Welcome => "welcome",
        Step::Components => "components",
        Step::Shortcut => "shortcut",
    }
}

pub(super) fn step_named(name: &str) -> Option<Step> {
    [Step::Welcome, Step::Components, Step::Shortcut]
        .into_iter()
        .find(|step| step_name(*step) == name)
}

pub(super) fn step_title(step: Step) -> String {
    match step {
        Step::Welcome => gettextrs::gettext("Dictation"),
        Step::Components => gettextrs::gettext("Install components"),
        Step::Shortcut => gettextrs::gettext("How to dictate"),
    }
}

/// Whether the install button stays focusable but takes no input: a run, or
/// the set-up after it, is going. Insensitive, it would drop the window's
/// focus, and a screen reader says nothing of an application with none.
fn install_button_held(running: bool, busy: bool) -> bool {
    running || busy
}

/// What the install button adds to its name: the step while one runs, without
/// its percentage, otherwise the download size.
fn install_description<'a>(step: Option<&'a str>, size: &'a str) -> &'a str {
    step.unwrap_or(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_button_is_held_while_a_run_or_the_set_up_goes() {
        assert!(install_button_held(true, false));
        assert!(install_button_held(false, true));
        assert!(install_button_held(true, true));
    }

    #[test]
    fn the_install_button_is_free_when_nothing_runs() {
        assert!(!install_button_held(false, false));
    }

    #[test]
    fn a_running_step_is_the_buttons_description_not_the_size() {
        assert_eq!(
            install_description(Some("Installing Dictation app"), "776\u{a0}MB"),
            "Installing Dictation app"
        );
    }

    #[test]
    fn the_size_is_the_buttons_description_when_nothing_runs() {
        assert_eq!(install_description(None, "776\u{a0}MB"), "776\u{a0}MB");
    }

    #[test]
    fn the_button_has_no_description_when_nothing_runs_and_there_is_no_size() {
        assert_eq!(install_description(None, ""), "");
    }

    #[test]
    fn a_wait_on_snapd_keeps_its_english_summary_for_the_log() {
        let stage = SetupStage::Waiting(ApplyProgress::Change {
            summary: "Auto-refresh snap \"myna\"".to_owned(),
        });

        assert_eq!(
            stage_text(&stage),
            "Waiting for other software changes to finish"
        );
        assert_eq!(
            stage_log(&stage),
            "waiting for snapd: Auto-refresh snap \"myna\""
        );
    }

    #[test]
    fn a_connect_names_the_model_not_its_engine() {
        let stage = SetupStage::Connecting("myna-parakeet".to_owned());

        assert_eq!(stage_text(&stage), "Setting up speech-to-text model");
        assert_eq!(
            stage_log(&stage),
            "connecting myna:backend to myna-parakeet"
        );
    }

    #[test]
    fn a_download_over_100_mb_is_sized_in_whole_megabytes() {
        assert_eq!(download_size(10_133_504), glib::format_size(10_133_504));
        assert_eq!(download_size(775_593_984), "776\u{a0}MB");
        assert_eq!(download_size(100_000_000), "100\u{a0}MB");
        assert_eq!(download_size(99_999_999), glib::format_size(99_999_999));
        assert_eq!(download_size(999_499_999), "999\u{a0}MB");
        assert_eq!(download_size(999_500_000), glib::format_size(999_500_000));
        assert_eq!(
            download_size(4_172_693_504),
            glib::format_size(4_172_693_504)
        );
    }
}
