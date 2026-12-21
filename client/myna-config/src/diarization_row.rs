//! The row under a setup's Label speakers switch while speaker
//! identification is not there: it says so and installs it in place, with
//! the progress of every add-on install, rather than send the user to a
//! terminal. Installed and connected is only snapd's word: whether a
//! provider answers is the daemon's `Features`, and a snap that is there but
//! not serving says so, with the command that restarts it.

use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

use crate::processing_ui::{Action, ProcessingUi};
use myna_control::text_install::Standing;

/// The speaker identification snap Settings installs.
pub(crate) const SNAP: &str = myna_control::addons::DIARIZATION_SNAP;

/// Its model, which the snap does nothing without.
const COMPONENT: &str = "model-nemotron-3-diarization-int8";

/// What the daemon's `Features` says of speaker identification: none while
/// it is away, unreadable or too old to say.
pub(crate) fn parse(json: Option<&str>) -> Option<bool> {
    let features: myna_graphs::features::Features = serde_json::from_str(json?).ok()?;
    Some(features.diarization)
}

/// After a restart, ask the daemon to look again every second until a
/// provider answers, for 45 s at most: it looks only when asked.
pub(crate) async fn await_provider(
    answers: impl Fn() -> bool,
    look: impl Fn(),
    sleep: &dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()>>>,
) {
    for _ in 0..45 {
        if answers() {
            return;
        }
        look();
        sleep(Duration::from_secs(1)).await;
    }
}

/// How speaker identification fails a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// The snap or its connection is not there.
    Missing,
    /// Installed and connected, but no provider answers the daemon.
    NotRunning,
}

/// What is wrong with speaker identification, when anything is. The
/// daemon's word that it has no provider outweighs snapd's standing.
pub(crate) fn trouble(standing: Standing, daemon: Option<bool>) -> Option<Trouble> {
    if !(standing.installed && standing.connected) {
        Some(Trouble::Missing)
    } else if daemon == Some(false) {
        Some(Trouble::NotRunning)
    } else {
        None
    }
}

/// What the row shows while the service starts again.
fn starting() -> gtk::Box {
    let label = gtk::Label::new(Some(&gettextrs::gettext("Restarting…")));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    let shown = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    shown.append(&label);
    shown.append(&gtk::Spinner::builder().spinning(true).build());
    shown
}

/// The row offering the install, or none when it is there or snapd has
/// not said yet.
pub(crate) fn row(ui: &Rc<ProcessingUi>) -> Option<adw::ActionRow> {
    let standing = ui.standings.borrow().get(SNAP).copied()?;
    let trouble = trouble(standing, *ui.diarizing.borrow())?;
    let subtitle = match trouble {
        Trouble::Missing => {
            gettextrs::gettext("Not installed. Speakers stay unlabelled until it is.")
        }
        Trouble::NotRunning => {
            gettextrs::gettext("Not running, so speakers stay unlabelled until it starts.")
        }
    };
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Speaker identification"))
        .subtitle(&subtitle)
        .subtitle_lines(0)
        .title_lines(0)
        .use_markup(false)
        .build();
    row.set_widget_name("diarization");
    if ui.working_on(SNAP) {
        let progress: gtk::Widget = if trouble == Trouble::NotRunning && ui.busy_with(SNAP) {
            starting().upcast()
        } else {
            ui.status_for(SNAP)
        };
        crate::ui::narrow::stack_when_narrow(&row, &[progress], |_| {});
        return Some(row);
    }
    if trouble == Trouble::NotRunning {
        let button = gtk::Button::builder()
            .label(gettextrs::gettext("Restart"))
            .valign(gtk::Align::Center)
            .build();
        crate::processing_ui::describe(button.upcast_ref(), &subtitle);
        button.connect_clicked({
            let ui = Rc::downgrade(ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.change_addon(SNAP, Action::Restart);
                }
            }
        });
        crate::ui::narrow::stack_when_narrow(&row, &[button.upcast()], |_| {});
        return Some(row);
    }
    if !crate::ui::capabilities::can_install_providers() {
        row.add_suffix(&crate::ui::capabilities::not_installed());
        return Some(row);
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .build();
    crate::processing_ui::describe(button.upcast_ref(), &subtitle);
    button.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_addon(SNAP, Action::Install(vec![COMPONENT.to_owned()]));
            }
        }
    });
    crate::ui::narrow::stack_when_narrow(&row, &[button.upcast()], |_| {});
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stands(ui: &ProcessingUi, installed: bool, connected: bool) {
        let standing = Standing {
            installed,
            connected,
            network: false,
        };
        ui.standings.borrow_mut().insert(SNAP.into(), standing);
    }

    fn pressed(ui: &Rc<ProcessingUi>) -> Option<(String, Action)> {
        let row = row(ui)?;
        let mut inside = Vec::new();
        crate::processing_ui::tests::all(row.upcast_ref(), &mut inside);
        let button = inside
            .into_iter()
            .find_map(|w| w.downcast::<gtk::Button>().ok())
            .expect("an Install button");
        button.emit_clicked();
        ui.requested.borrow_mut().pop()
    }

    #[test]
    fn a_press_while_another_install_runs_waits_and_the_row_says_so() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) =
                crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
            stands(&ui, false, false);
            *ui.busy.borrow_mut() = Some("myna-text".into());
            assert_eq!(pressed(&ui), None, "not started meanwhile");
            assert!(ui.queued_for(SNAP));
            let waiting = row(&ui).expect("the row stays");
            assert_eq!(
                crate::processing_ui::tests::waiting_notes(waiting.upcast_ref()),
                1
            );
        });
    }

    #[test]
    fn a_stopped_service_waits_for_the_running_install_before_it_restarts() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) =
                crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
            stands(&ui, true, true);
            *ui.diarizing.borrow_mut() = Some(false);
            *ui.busy.borrow_mut() = Some("myna-text".into());
            assert_eq!(pressed(&ui), None);
            assert!(ui.queued_for(SNAP));
            let waiting = row(&ui).expect("the row stays");
            assert_eq!(
                crate::processing_ui::tests::waiting_notes(waiting.upcast_ref()),
                1,
                "waiting, not the service's own start spinner"
            );
            assert_eq!(
                ui.finished(),
                Some((SNAP.to_owned(), Action::Restart)),
                "it runs after the install"
            );
        });
    }

    /// What the privileged step runs for the row's Install, from the same
    /// plan the runtime builds.
    #[test]
    fn what_the_row_installs_passes_the_privileged_validator() {
        use myna_control::adapters::snap::apply_plan::{PlanKind, PlanOperation, validate_plan};
        use myna_control::command::CommandRequest;
        for standing in [
            Standing::default(),
            Standing {
                installed: true,
                connected: false,
                network: false,
            },
        ] {
            let plan =
                myna_control::text_install::set_up_plan(SNAP, &[COMPONENT.to_owned()], standing);
            let operations: Vec<CommandRequest> =
                myna_control::adapters::snap::system_configurator::set_up_arguments(&plan)
                    .into_iter()
                    .map(|arguments| CommandRequest::new("snap".to_owned(), arguments))
                    .collect();
            let json =
                myna_control::adapters::snap::apply_plan::encode_plan(PlanKind::SetUp, &operations)
                    .expect("the client builds a plan the executor takes");
            let decoded: Vec<PlanOperation> = serde_json::from_str(&json).expect("a plan");
            assert_eq!(validate_plan(PlanKind::SetUp, &decoded), Ok(()));
        }
    }

    /// The provider shows only in a look made after it is up, as the
    /// daemon's does.
    #[test]
    fn a_restart_is_over_once_a_look_finds_the_provider() {
        use std::cell::Cell;
        for (up_after, looks_made, slept) in [(0, 1, 1), (3, 4, 4), (1000, 45, 45)] {
            let (seconds, looks, found) = (Cell::new(0), Cell::new(0), Cell::new(false));
            let sleep = |_| -> Pin<Box<dyn Future<Output = ()>>> {
                seconds.set(seconds.get() + 1);
                Box::pin(std::future::ready(()))
            };
            let look = || {
                looks.set(looks.get() + 1);
                found.set(seconds.get() >= up_after);
            };
            gtk::glib::MainContext::new().block_on(await_provider(|| found.get(), look, &sleep));
            assert_eq!((looks.get(), seconds.get()), (looks_made, slept));
        }
    }

    #[test]
    fn the_row_installs_the_snap_with_its_model_and_is_gone_once_there() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) =
                crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
            assert!(row(&ui).is_none(), "snapd has not said yet");
            stands(&ui, false, false);
            assert_eq!(
                pressed(&ui),
                Some((SNAP.to_owned(), Action::Install(vec![COMPONENT.into()])))
            );
            stands(&ui, true, false);
            assert!(pressed(&ui).is_some(), "installed but not connected");
            stands(&ui, true, true);
            assert!(row(&ui).is_none());
        });
    }

    #[test]
    fn installed_and_connected_is_not_running_when_the_daemon_has_no_provider() {
        let there = Standing {
            installed: true,
            connected: true,
            network: false,
        };
        assert_eq!(trouble(there, Some(false)), Some(Trouble::NotRunning));
        assert_eq!(trouble(there, Some(true)), None);
        assert_eq!(trouble(there, None), None, "the daemon has not said");
        assert_eq!(
            trouble(Standing::default(), Some(true)),
            Some(Trouble::Missing)
        );
    }

    #[test]
    fn the_daemons_features_say_whether_a_provider_answers() {
        assert_eq!(
            parse(Some(r#"{"speech":[],"diarization":true}"#)),
            Some(true)
        );
        assert_eq!(
            parse(Some(r#"{"speech":[],"diarization":false}"#)),
            Some(false)
        );
        assert_eq!(parse(Some("")), None);
        assert_eq!(parse(None), None);
    }

    #[test]
    fn the_row_says_not_running_with_the_fix_and_no_install_button() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) =
                crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
            stands(&ui, true, true);
            assert!(row(&ui).is_none(), "the daemon has not said");
            *ui.diarizing.borrow_mut() = Some(true);
            assert!(row(&ui).is_none());
            *ui.diarizing.borrow_mut() = Some(false);
            assert_eq!(
                pressed(&ui),
                Some((SNAP.to_owned(), Action::Restart)),
                "Restart, not Install"
            );
            let text = row(&ui).and_then(|r| r.subtitle()).unwrap_or_default();
            assert!(!text.contains("sudo"), "no command for the person: {text}");
        });
    }

    /// What the Restart button runs as root, from the plan the runtime
    /// builds, through the privileged validator; and nothing broader.
    #[test]
    fn what_restart_runs_passes_the_privileged_validator_and_nothing_broader() {
        use myna_control::adapters::snap::apply_plan::{
            PlanKind, PlanOperation, encode_plan, validate_plan,
        };
        use myna_control::command::CommandRequest;
        let plan_of = |arguments: Vec<String>| {
            encode_plan(
                PlanKind::SetUp,
                &[CommandRequest::new("snap".to_owned(), arguments)],
            )
        };
        let restart = myna_control::adapters::snap::system_configurator::restart_arguments;
        let json = plan_of(restart(SNAP)).expect("the client builds a plan the executor takes");
        let decoded: Vec<PlanOperation> = serde_json::from_str(&json).expect("a plan");
        assert_eq!(validate_plan(PlanKind::SetUp, &decoded), Ok(()));
        for other in ["myna", "myna-parakeet", "snapd", "myna-diarization-evil"] {
            assert!(plan_of(restart(other)).is_err(), "{other}");
        }
        let extra = ["restart", SNAP, "--reload"].map(String::from).to_vec();
        assert!(plan_of(extra).is_err());
    }
}
