//! The row under a setup's Label speakers switch while speaker
//! identification is not there: it says so and installs it in place, with
//! the progress of every add-on install, rather than send the user to a
//! terminal. Settings only learns it from snapd's standing, so a snap that
//! is installed and connected is taken to be working.

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

use crate::processing_ui::{Action, ProcessingUi};
use crate::text_install::Standing;

/// The speaker identification snap Settings installs.
pub(crate) const SNAP: &str = myna_core::diarization::CURATED[0];

/// Its model, which the snap does nothing without.
const COMPONENT: &str = "model-nemotron-3-diarization-int8";

/// Whether `standing` lacks speaker identification.
fn missing(standing: Standing) -> bool {
    !(standing.installed && standing.connected)
}

/// The row offering the install, or none when it is there or snapd has
/// not said yet.
pub(crate) fn row(ui: &Rc<ProcessingUi>) -> Option<adw::ActionRow> {
    let standing = ui.standings.borrow().get(SNAP).copied()?;
    if !missing(standing) {
        return None;
    }
    let subtitle = gettextrs::gettext("Not installed. Speakers stay unlabelled until it is.");
    let row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Speaker identification"))
        .subtitle(&subtitle)
        .subtitle_lines(0)
        .title_lines(0)
        .use_markup(false)
        .build();
    row.set_widget_name("diarization");
    if ui.busy_with(SNAP) {
        row.add_suffix(&ui.meter());
        return Some(row);
    }
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Install"))
        .valign(gtk::Align::Center)
        .sensitive(!ui.busy())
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
    row.add_suffix(&button);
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

    /// What the privileged step runs for the row's Install, from the same
    /// plan the configurator builds.
    #[test]
    fn what_the_row_installs_passes_the_privileged_validator() {
        use crate::apply_plan::{validate_plan, PlanKind, PlanOperation};
        use crate::command::CommandRequest;
        for standing in [
            Standing::default(),
            Standing {
                installed: true,
                connected: false,
                network: false,
            },
        ] {
            let plan = crate::text_install::set_up_plan(SNAP, &[COMPONENT.to_owned()], standing);
            let operations: Vec<CommandRequest> =
                crate::adapters::system_configurator::set_up_arguments(&plan)
                    .into_iter()
                    .map(|arguments| CommandRequest::new("snap".to_owned(), arguments))
                    .collect();
            let json = crate::apply_plan::encode_plan(PlanKind::SetUp, &operations)
                .expect("the client builds a plan the executor takes");
            let decoded: Vec<PlanOperation> = serde_json::from_str(&json).expect("a plan");
            assert_eq!(validate_plan(PlanKind::SetUp, &decoded), Ok(()));
        }
    }

    #[test]
    fn the_row_installs_the_snap_with_its_model_and_is_gone_once_there() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) =
                crate::processing_ui::tests::installed(&myna_core::graphs::Graphs::shipped());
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
}
