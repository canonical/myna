use myna_core::language::ModelFamily;

use super::*;
use crate::snap_install::INSTALL_FLAG;

fn snap(name: &str) -> InstalledSnap {
    InstalledSnap {
        name: name.to_owned(),
        version: "1".to_owned(),
        ..InstalledSnap::default()
    }
}

fn ready() -> Machine {
    Machine {
        user_daemons: true,
        ..Machine::new(&[snap("myna")], 1)
    }
}

fn with_extension(extension: ComponentStatus) -> Vec<Component> {
    assess(Machine {
        status_surface: extension,
        ..ready()
    })
}

#[test]
fn a_login_is_asked_for_only_while_something_waits_for_it() {
    let waiting = |extension, input_method| {
        Waiting::of(&assess(Machine {
            status_surface: extension,
            input_method: Some(input_method),
            ..ready()
        }))
    };
    let (done, later) = (ComponentStatus::Active, ComponentStatus::ActiveAfterRelogin);
    assert_eq!(waiting(done, done), None);
    let sentence = |waiting: Option<Waiting>| waiting.map(Waiting::sentence);
    assert_eq!(
        sentence(waiting(later, done)).as_deref(),
        Some(
            "Log out and back in to finish setting up: until then captions and \
             the dictation indicator do not show."
        )
    );
    assert_eq!(
        sentence(waiting(done, later)).as_deref(),
        Some(
            "Log out and back in to finish setting up: until then Myna cannot \
             type your words into other apps."
        )
    );
    let both = sentence(waiting(later, later)).unwrap();
    assert!(
        both.contains("cannot type") && both.contains("captions"),
        "{both}"
    );
}

#[test]
fn the_banner_headline_is_short_and_says_what_it_is_for() {
    let headline = |typing, indicator| Waiting { typing, indicator }.headline();
    assert_eq!(
        headline(false, true),
        "Log out and back in to finish setting up captions"
    );
    assert_eq!(
        headline(true, false),
        "Log out and back in to type your words into other apps"
    );
    assert_eq!(
        headline(true, true),
        "Log out and back in to finish setting up"
    );
}

#[test]
fn a_bare_machine_needs_onboarding() {
    assert!(needs_onboarding(&assess(Machine::new(&[], 0))));
}

#[test]
fn an_installed_backend_snap_is_not_a_discovered_backend() {
    // The snap being on disk says nothing about it publishing the socket
    // interface; discovery is the only source for that.
    let machine = Machine::new(&[snap("myna"), snap("myna-parakeet")], 0);
    assert!(!machine.backend_discovered);
    assert!(needs_onboarding(&assess(machine)));
}

#[test]
fn every_component_is_assessed_in_the_order_the_step_lists_them() {
    let ids: Vec<ComponentId> = assess(Machine::default())
        .iter()
        .map(|component| component.id)
        .collect();
    // The input method is listed only where the desktop needs it.
    let mut all = ComponentId::ALL.to_vec();
    all.retain(|id| *id != ComponentId::InputMethod);
    assert_eq!(ids, all);
    let with_input_method = assess(Machine {
        input_method: Some(ComponentStatus::Active),
        ..Machine::default()
    });
    let ids: Vec<ComponentId> = with_input_method.iter().map(|c| c.id).collect();
    assert_eq!(ids, ComponentId::ALL);
}

#[test]
fn only_the_desktops_pieces_are_optional() {
    let optional: Vec<ComponentId> = ComponentId::ALL
        .into_iter()
        .filter(|id| !id.required())
        .collect();
    assert_eq!(
        optional,
        [ComponentId::InputMethod, ComponentId::StatusSurface]
    );
}

#[test]
fn an_input_method_the_wizard_can_set_up_is_run_after_the_snaps() {
    let machine = |input_method| Machine {
        input_method: Some(input_method),
        ..Machine::new(&[], 0)
    };
    let plan = install_plan(&assess(machine(ComponentStatus::NeedsRelogin)));
    assert_eq!(
        plan,
        [
            ComponentId::UserDaemons,
            ComponentId::Myna,
            ComponentId::Model,
            ComponentId::InputMethod
        ]
    );
    let components = assess(Machine {
        user_daemons: true,
        ..Machine::new(&[snap("myna")], 1)
    });
    assert_eq!(
        set_up_steps(&components, &[]),
        <[ComponentId; 0]>::default()
    );
    let components = assess(Machine {
        input_method: Some(ComponentStatus::NeedsRelogin),
        ..ready()
    });
    assert_eq!(
        next_install(&components, &[]),
        Some(ComponentId::InputMethod)
    );
    assert_eq!(
        set_up_steps(&components, &[]),
        <[ComponentId; 0]>::default()
    );
    assert_eq!(
        installs(ComponentId::InputMethod, &model_offer(&["en"], false)),
        None
    );
}

#[test]
fn what_a_desktop_piece_reports_is_what_the_step_shows() {
    for (status, state) in [
        (ComponentStatus::Active, ComponentState::Satisfied),
        (
            ComponentStatus::ActiveAfterRelogin,
            ComponentState::AfterRelogin,
        ),
        (ComponentStatus::Inactive, ComponentState::Missing),
        (ComponentStatus::NeedsRelogin, ComponentState::Missing),
        (
            ComponentStatus::Blocked(Blocker::Incompatible),
            ComponentState::Unavailable(Unavailable::Incompatible),
        ),
        (
            ComponentStatus::Failed,
            ComponentState::Unavailable(Unavailable::Failed),
        ),
        (
            ComponentStatus::Unavailable,
            ComponentState::Unavailable(Unavailable::NotInstalled),
        ),
    ] {
        let components = assess(Machine {
            input_method: Some(status),
            ..ready()
        });
        let found = components
            .iter()
            .find(|component| component.id == ComponentId::InputMethod)
            .map(|component| component.state);
        assert_eq!(found, Some(state), "{status:?}");
        // An input method nothing could be typed through holds the
        // wizard; only the user can fix one not installed, or another in
        // its place.
        let holds = matches!(
            status,
            ComponentStatus::Inactive
                | ComponentStatus::NeedsRelogin
                | ComponentStatus::Unavailable
                | ComponentStatus::Blocked(Blocker::Incompatible)
        );
        assert_eq!(needs_onboarding(&components), holds, "{status:?}");
        assert_eq!(input_method_holds(status), holds, "{status:?}");
        assert_eq!(
            input_method_blocker(&components).is_some(),
            matches!(
                status,
                ComponentStatus::Unavailable | ComponentStatus::Blocked(Blocker::Incompatible)
            ),
            "{status:?}"
        );
    }
    let components = assess(Machine {
        input_method: Some(ComponentStatus::ActiveAfterRelogin),
        ..ready()
    });
    assert!(relogin_pending(&components));
}

#[test]
fn an_input_method_nothing_can_be_typed_through_blocks_the_step() {
    let components = assess(Machine {
        input_method: Some(ComponentStatus::Unavailable),
        ..ready()
    });
    assert!(needs_onboarding(&components));
    assert!(!can_advance(Step::Components, &components));
    assert!(polls(Step::Components, &components));
    assert_eq!(install_plan(&components), <[ComponentId; 0]>::default());
    assert!(!settled(&components));
    assert_eq!(install_view(&components, None), InstallView::Blocked);
    assert_eq!(
        input_method_blocker(&components),
        Some(Unavailable::NotInstalled)
    );
    assert_eq!(input_method_blocker(&assess(ready())), None);
    let components = assess(Machine {
        input_method: Some(ComponentStatus::Blocked(Blocker::Incompatible)),
        ..ready()
    });
    assert!(!can_advance(Step::Components, &components));
    assert_eq!(install_plan(&components), <[ComponentId; 0]>::default());
    assert_eq!(
        input_method_blocker(&components),
        Some(Unavailable::Incompatible)
    );
}

#[test]
fn an_input_method_not_set_up_opens_the_wizard_to_turn_it_on() {
    let components = assess(Machine {
        input_method: Some(ComponentStatus::Inactive),
        ..ready()
    });
    assert!(needs_onboarding(&components));
    assert!(!can_advance(Step::Components, &components));
    assert_eq!(install_plan(&components), [ComponentId::InputMethod]);
    assert_eq!(install_view(&components, None), InstallView::Offer);
    assert_eq!(input_method_blocker(&components), None);
}

#[test]
fn the_flag_is_required_even_with_myna_installed() {
    // An installed Myna keeps running with the flag unset, but snapd then
    // refuses its refreshes (measured on Noble).
    let machine = Machine {
        user_daemons: false,
        ..ready()
    };
    assert!(needs_onboarding(&assess(machine)));
}

#[test]
fn a_missing_extension_does_not_open_the_wizard() {
    for extension in [
        ComponentStatus::Unavailable,
        ComponentStatus::Inactive,
        ComponentStatus::NeedsRelogin,
        ComponentStatus::Blocked(Blocker::Shadowed),
        ComponentStatus::Failed,
        ComponentStatus::Blocked(Blocker::Incompatible),
        ComponentStatus::Blocked(Blocker::Locked),
    ] {
        assert!(
            !needs_onboarding(&with_extension(extension)),
            "{extension:?}"
        );
    }
}

#[test]
fn the_component_step_gates_on_the_required_components_only() {
    let bare = assess(Machine::default());
    assert!(can_advance(Step::Welcome, &bare));
    assert!(!can_advance(Step::Components, &bare));

    let model_missing = assess(Machine {
        backend_discovered: false,
        ..ready()
    });
    assert!(!can_advance(Step::Components, &model_missing));
    let flag_missing = assess(Machine {
        user_daemons: false,
        ..ready()
    });
    assert!(!can_advance(Step::Components, &flag_missing));
    assert!(can_advance(
        Step::Components,
        &with_extension(ComponentStatus::Unavailable)
    ));
    assert!(can_advance(
        Step::Components,
        &with_extension(ComponentStatus::Inactive)
    ));
}

#[test]
fn the_forward_button_leads_only_when_moving_on_is_the_step_s_main_action() {
    let bare = assess(Machine::default());
    assert!(forward_leads(Step::Welcome, &bare, true));
    assert!(!forward_leads(Step::Components, &bare, false));
    assert!(forward_leads(Step::Components, &assess(ready()), true));
    assert!(forward_leads(Step::Shortcut, &bare, false));
    assert!(!forward_leads(Step::Shortcut, &assess(ready()), true));
}

#[test]
fn the_extension_is_satisfied_only_when_enabled() {
    let state = |extension| with_extension(extension)[3].state;
    assert_eq!(state(ComponentStatus::Active), ComponentState::Satisfied);
    assert_eq!(state(ComponentStatus::Inactive), ComponentState::Missing);
    // Listing an unscanned copy is the wizard's to do; once listed, only
    // a re-login is left.
    assert_eq!(
        state(ComponentStatus::NeedsRelogin),
        ComponentState::Missing
    );
    assert_eq!(
        state(ComponentStatus::ActiveAfterRelogin),
        ComponentState::AfterRelogin
    );
    assert_eq!(
        state(ComponentStatus::Blocked(Blocker::Shadowed)),
        ComponentState::Unavailable(Unavailable::Shadowed)
    );
    assert_eq!(
        state(ComponentStatus::Blocked(Blocker::TurnedOff)),
        ComponentState::Unavailable(Unavailable::TurnedOff)
    );
    assert_eq!(
        state(ComponentStatus::Failed),
        ComponentState::Unavailable(Unavailable::Failed)
    );
    assert_eq!(
        state(ComponentStatus::Blocked(Blocker::Incompatible)),
        ComponentState::Unavailable(Unavailable::Incompatible)
    );
    assert_eq!(
        state(ComponentStatus::Blocked(Blocker::Locked)),
        ComponentState::Unavailable(Unavailable::Locked)
    );
    assert_eq!(
        state(ComponentStatus::Unavailable),
        ComponentState::Unavailable(Unavailable::NotInstalled)
    );
}

fn copies(system: bool, user: bool) -> ExtensionCopies {
    ExtensionCopies { system, user }
}

#[test]
fn only_a_system_copy_counts() {
    let info = |system, run| Some(ExtensionInfo { system, run });
    let packaged = copies(true, false);
    let listed = ExtensionListing::Enabled;
    assert_eq!(
        extension_state(info(true, ExtensionRun::Enabled), packaged, listed),
        ComponentStatus::Active
    );
    assert_eq!(
        extension_state(info(true, ExtensionRun::Disabled), packaged, listed),
        ComponentStatus::Inactive
    );
    for (run, state) in [
        (ExtensionRun::Failed, ComponentStatus::Failed),
        (
            ExtensionRun::OutOfDate,
            ComponentStatus::Blocked(Blocker::Incompatible),
        ),
        (
            ExtensionRun::Locked,
            ComponentStatus::Blocked(Blocker::Locked),
        ),
    ] {
        assert_eq!(extension_state(info(true, run), packaged, listed), state);
    }
    assert_eq!(
        extension_state(info(true, ExtensionRun::TurnedOff), packaged, listed),
        ComponentStatus::Blocked(Blocker::TurnedOff)
    );
    // A development copy in ~/.local, enabled or not, is not what ships.
    assert_eq!(
        extension_state(
            info(false, ExtensionRun::Enabled),
            copies(false, true),
            listed
        ),
        ComponentStatus::Unavailable
    );
    assert_eq!(
        extension_state(None, ExtensionCopies::default(), listed),
        ComponentStatus::Unavailable
    );
}

#[test]
fn a_system_copy_the_shell_has_not_scanned_needs_a_relogin() {
    assert_eq!(
        extension_state(None, copies(true, false), ExtensionListing::Unlisted),
        ComponentStatus::NeedsRelogin
    );
    // gnome-shell still lists a deleted user copy it scanned at login.
    assert_eq!(
        extension_state(
            Some(ExtensionInfo {
                system: false,
                run: ExtensionRun::Disabled
            }),
            copies(true, false),
            ExtensionListing::Unlisted
        ),
        ComponentStatus::NeedsRelogin
    );
}

#[test]
fn an_unscanned_copy_follows_the_user_s_extension_settings() {
    let unscanned = |listing| extension_state(None, copies(true, false), listing);
    assert_eq!(
        unscanned(ExtensionListing::Enabled),
        ComponentStatus::ActiveAfterRelogin
    );
    assert_eq!(
        unscanned(ExtensionListing::Locked),
        ComponentStatus::Blocked(Blocker::Locked)
    );
    assert_eq!(
        unscanned(ExtensionListing::TurnedOff),
        ComponentStatus::Blocked(Blocker::TurnedOff)
    );
    // No org.gnome.shell schema: no gnome-shell to run it.
    assert_eq!(
        unscanned(ExtensionListing::Unknown),
        ComponentStatus::Unavailable
    );
    // What gnome-shell reports wins over its settings.
    assert_eq!(
        extension_state(
            Some(ExtensionInfo {
                system: true,
                run: ExtensionRun::Disabled
            }),
            copies(true, false),
            ExtensionListing::Enabled
        ),
        ComponentStatus::Inactive
    );
}

#[test]
fn only_an_extension_listed_for_the_next_login_asks_for_a_relogin() {
    assert!(relogin_pending(&with_extension(
        ComponentStatus::ActiveAfterRelogin
    )));
    for extension in [
        ComponentStatus::Active,
        ComponentStatus::Inactive,
        ComponentStatus::NeedsRelogin,
        ComponentStatus::Unavailable,
    ] {
        assert!(
            !relogin_pending(&with_extension(extension)),
            "{extension:?}"
        );
    }
}

#[test]
fn an_extension_listed_for_the_next_login_is_installed() {
    let components = with_extension(ComponentStatus::ActiveAfterRelogin);
    assert!(components[3].satisfied());
    assert_eq!(install_plan(&components), <[ComponentId; 0]>::default());
    assert_eq!(install_view(&components, None), InstallView::Installed);
    assert!(settled(&components));
}

#[test]
fn a_user_copy_on_disk_shadows_the_system_copy_past_a_relogin() {
    // gnome-shell loads the user data dir first and skips a uuid it has
    // already loaded, so the system copy never runs while this is there.
    for reported in [
        None,
        Some(ExtensionInfo {
            system: false,
            run: ExtensionRun::Disabled,
        }),
        Some(ExtensionInfo {
            system: false,
            run: ExtensionRun::Enabled,
        }),
    ] {
        assert_eq!(
            extension_state(reported, copies(true, true), ExtensionListing::Enabled),
            ComponentStatus::Blocked(Blocker::Shadowed),
            "{reported:?}"
        );
    }
}

#[test]
fn the_button_installs_what_is_missing_flag_first() {
    let bare = assess(Machine {
        status_surface: ComponentStatus::Inactive,
        ..Machine::default()
    });
    assert_eq!(
        install_plan(&bare),
        [
            ComponentId::UserDaemons,
            ComponentId::Myna,
            ComponentId::Model,
            ComponentId::StatusSurface
        ]
    );
    let myna_only = assess(Machine {
        user_daemons: true,
        status_surface: ComponentStatus::Active,
        ..Machine::new(&[snap("myna")], 0)
    });
    assert_eq!(install_plan(&myna_only), [ComponentId::Model]);
    assert_eq!(
        install_plan(&with_extension(ComponentStatus::Active)),
        <[ComponentId; 0]>::default()
    );
}

#[test]
fn an_extension_out_of_reach_is_skipped_silently() {
    for extension in [
        ComponentStatus::Unavailable,
        ComponentStatus::Blocked(Blocker::Shadowed),
        ComponentStatus::Blocked(Blocker::TurnedOff),
        ComponentStatus::Failed,
        ComponentStatus::Blocked(Blocker::Incompatible),
        ComponentStatus::Blocked(Blocker::Locked),
    ] {
        let components = with_extension(extension);
        assert!(install_plan(&components).is_empty(), "{extension:?}");
        assert_eq!(install_view(&components, None), InstallView::Installed);
    }
    for extension in [ComponentStatus::Inactive, ComponentStatus::NeedsRelogin] {
        assert_eq!(
            install_plan(&with_extension(extension)),
            [ComponentId::StatusSurface],
            "{extension:?}"
        );
    }
}

#[test]
fn the_size_covers_only_the_snaps_still_missing() {
    let cpu = model_offer(&["en"], false);
    let bare = assess(Machine::default());
    assert_eq!(
        remaining_download(&bare, &cpu),
        DownloadSize::Exact(MYNA_DOWNLOAD_BYTES + cpu.download_bytes)
    );
    let myna_only = assess(Machine {
        user_daemons: true,
        ..Machine::new(&[snap("myna")], 0)
    });
    assert_eq!(
        remaining_download(&myna_only, &cpu),
        DownloadSize::Exact(cpu.download_bytes)
    );
    let model_only = assess(Machine::new(&[], 1));
    assert_eq!(
        remaining_download(&model_only, &cpu),
        DownloadSize::Exact(MYNA_DOWNLOAD_BYTES)
    );
    // The flag and the extension download nothing.
    assert_eq!(
        remaining_download(&with_extension(ComponentStatus::Inactive), &cpu),
        DownloadSize::Exact(0)
    );
    let gpu = model_offer(&["en"], true);
    assert_eq!(
        remaining_download(&bare, &gpu),
        DownloadSize::UpTo(MYNA_DOWNLOAD_BYTES + gpu.download_bytes)
    );
    // Only a missing model makes it an upper bound.
    assert_eq!(
        remaining_download(&model_only, &gpu),
        DownloadSize::Exact(MYNA_DOWNLOAD_BYTES)
    );
}

#[test]
fn the_button_offers_installs_or_says_installed() {
    let bare = assess(Machine::default());
    assert_eq!(install_view(&bare, None), InstallView::Offer);
    assert_eq!(
        install_view(&bare, Some(ComponentId::Myna)),
        InstallView::Installing(ComponentId::Myna)
    );
    let complete = with_extension(ComponentStatus::Active);
    assert_eq!(install_view(&complete, None), InstallView::Installed);
    // A disabled extension is still something the button turns on.
    assert_eq!(
        install_view(&with_extension(ComponentStatus::Inactive), None),
        InstallView::Offer
    );
}

#[test]
fn a_run_takes_each_missing_component_once() {
    let bare = assess(Machine::default());
    assert_eq!(next_install(&bare, &[]), Some(ComponentId::UserDaemons));
    // A step that succeeded but a read does not show yet is not retried.
    assert_eq!(
        next_install(&bare, &[ComponentId::UserDaemons]),
        Some(ComponentId::Myna)
    );
    assert_eq!(
        next_install(
            &bare,
            &[
                ComponentId::UserDaemons,
                ComponentId::Myna,
                ComponentId::Model
            ]
        ),
        None
    );
    assert_eq!(
        next_install(&with_extension(ComponentStatus::Active), &[]),
        None
    );
}

#[test]
fn one_set_up_takes_the_flag_and_the_missing_snaps_together() {
    let bare = assess(Machine {
        status_surface: ComponentStatus::Inactive,
        ..Machine::default()
    });
    assert_eq!(
        set_up_steps(&bare, &[]),
        [
            ComponentId::UserDaemons,
            ComponentId::Myna,
            ComponentId::Model
        ]
    );
    // The snaps still missing after the flag stay one set-up.
    assert_eq!(
        set_up_steps(&bare, &[ComponentId::UserDaemons]),
        [ComponentId::Myna, ComponentId::Model]
    );
    assert_eq!(
        set_up_steps(
            &bare,
            &[
                ComponentId::UserDaemons,
                ComponentId::Myna,
                ComponentId::Model
            ]
        ),
        <[ComponentId; 0]>::default()
    );
    // The flag alone, with Myna and a model installed.
    let flag_only = assess(Machine {
        myna_installed: true,
        backend_discovered: true,
        ..Machine::default()
    });
    assert_eq!(set_up_steps(&flag_only, &[]), [ComponentId::UserDaemons]);
    let flagged = assess(Machine {
        user_daemons: true,
        ..Machine::default()
    });
    assert_eq!(
        set_up_steps(&flagged, &[]),
        [ComponentId::Myna, ComponentId::Model]
    );
}

#[test]
fn a_set_up_connects_the_model_it_installs() {
    let offer = model_offer(&["en"], false);
    assert_eq!(
        set_up_plan(
            &[
                ComponentId::UserDaemons,
                ComponentId::Myna,
                ComponentId::Model
            ],
            &offer
        ),
        crate::ports::SetUpPlan {
            flag: true,
            installs: vec![MYNA_SNAP.to_owned(), "myna-parakeet".to_owned()],
            connect: Some("myna-parakeet".to_owned()),
        }
    );
    // A model installed already is left to the setup after the run.
    assert_eq!(
        set_up_plan(&[ComponentId::Myna], &offer),
        crate::ports::SetUpPlan {
            flag: false,
            installs: vec![MYNA_SNAP.to_owned()],
            connect: None,
        }
    );
}

#[test]
fn a_failed_set_up_names_the_step_whose_command_failed() {
    use crate::ports::FailedStep;
    let command = |arguments: &[&str]| FailedStep::Command {
        executable: "snap".to_owned(),
        arguments: arguments.iter().map(|value| (*value).to_owned()).collect(),
        exit_status: Some(1),
        stderr: String::new(),
    };
    assert_eq!(
        failed_set_up_step(Some(&command(&["install", INSTALL_FLAG, "myna"]))),
        ComponentId::Myna
    );
    assert_eq!(
        failed_set_up_step(Some(&command(&["install", INSTALL_FLAG, "myna-parakeet"]))),
        ComponentId::Model
    );
    assert_eq!(
        failed_set_up_step(Some(&command(&[
            "set",
            "system",
            "experimental.user-daemons=true"
        ]))),
        ComponentId::UserDaemons
    );
    assert_eq!(
        failed_set_up_step(Some(&command(&[
            "connect",
            "myna:backend",
            "myna-parakeet:provider"
        ]))),
        ComponentId::Model
    );
    // pkexec refusing the prompt names pkexec, before any step ran.
    assert_eq!(
        failed_set_up_step(Some(&FailedStep::Command {
            executable: "pkexec".to_owned(),
            arguments: Vec::new(),
            exit_status: Some(127),
            stderr: String::new(),
        })),
        ComponentId::UserDaemons
    );
    assert_eq!(failed_set_up_step(None), ComponentId::UserDaemons);
}

#[test]
fn the_model_size_is_an_upper_bound_only_with_an_nvidia_gpu() {
    // The install hook falls back to the CPU engine when the GPU has no
    // driver, so the GPU total is the most it downloads.
    assert!(!model_offer(&["en"], false).upper_bound);
    assert!(model_offer(&["en"], true).upper_bound);
}

#[test]
fn only_the_component_step_polls_and_only_while_something_required_is_missing() {
    let bare = assess(Machine::default());
    assert!(polls(Step::Components, &bare));
    assert!(!polls(
        Step::Components,
        &with_extension(ComponentStatus::Unavailable)
    ));
    assert!(!polls(Step::Welcome, &bare));
    assert!(!polls(Step::Shortcut, &bare));
}

#[test]
fn only_the_last_component_appearing_moves_on_by_itself() {
    let bare = assess(Machine::default());
    let complete = with_extension(ComponentStatus::Active);
    let required_only = with_extension(ComponentStatus::Unavailable);
    let disabled = with_extension(ComponentStatus::Inactive);
    assert!(completes(&bare, &complete));
    // An extension out of reach is skipped silently: it holds nothing.
    assert!(completes(&bare, &required_only));
    // Only the extension missing is not a wait the user looked away from.
    assert!(!completes(&disabled, &complete));
    assert!(!completes(&disabled, &required_only));
    assert!(!completes(&bare, &disabled));
    assert!(!completes(&complete, &complete));
    assert!(!completes(&complete, &bare));
}

#[test]
fn the_model_offer_is_the_family_best_for_the_first_language() {
    use ModelFamily::{FunAsr, Parakeet, Whisper};
    for (preferred, family) in [
        (&["en_US"][..], Parakeet),
        (&["zh_CN"], FunAsr),
        (&["ja_JP"], FunAsr),
        (&["ko_KR"], FunAsr),
        (&["yue_HK"], FunAsr),
        (&["cy_GB"], Whisper),
        (&["cy", "en"], Whisper),
    ] {
        for nvidia_gpu in [false, true] {
            assert_eq!(
                model_offer(preferred, nvidia_gpu),
                family_offer(family, nvidia_gpu),
                "{preferred:?}, GPU {nvidia_gpu}"
            );
        }
    }
    let cpu = model_offer(&["en"], false);
    assert_eq!(cpu.snap(), "myna-parakeet");
    assert_eq!(cpu.download_bytes, 775_593_984);
    assert_eq!(model_offer(&["en"], true).download_bytes, 4_172_693_504);
    // FunASR has no GPU engine to size for.
    let chinese = model_offer(&["zh_CN"], true);
    assert_eq!(chinese.snap(), "myna-funasr");
    assert_eq!(
        (chinese.download_bytes, chinese.upper_bound),
        (309_141_504, false)
    );
    assert_eq!(model_offer(&["cy"], false).snap(), "myna-whisper");
}

#[test]
fn whisper_is_told_the_language_it_was_installed_for() {
    let spoken = |preferred: &[&str]| spoken_language(&model_offer(preferred, false), preferred);
    assert_eq!(spoken(&["bn_IN"]).as_deref(), Some("bn"));
    assert_eq!(spoken(&["cy_GB", "en"]).as_deref(), Some("cy"));
    // glibc's Norwegian Bokmål is Whisper's "no".
    assert_eq!(spoken(&["nb_NO"]).as_deref(), Some("no"));
    // FunASR is told the Chinese, Japanese or Korean it serves.
    assert_eq!(spoken(&["zh_CN"]).as_deref(), Some("zh"));
    assert_eq!(spoken(&["ja_JP"]).as_deref(), Some("ja"));
    // Parakeet detects the language itself, and an IndicConformer
    // model serves only its own.
    assert_eq!(spoken(&["en_US"]), None);
    assert_eq!(spoken(&["hi_IN"]), None);
    // Whisper is the fallback for a language it cannot transcribe either.
    assert_eq!(model_offer(&["xh_ZA"], false).family, ModelFamily::Whisper);
    assert_eq!(spoken(&["xh_ZA"]), None);
}

#[test]
fn a_spoken_language_the_user_chose_is_kept() {
    use crate::domain::ClientSettingValue;
    use crate::ports::{ClientSettings, ClientSettingsError};
    use myna_settings::settings::KEY_LANGUAGE;
    #[derive(Default)]
    struct Store(std::cell::RefCell<Option<ClientSettingValue>>);
    impl ClientSettings for Store {
        fn list(&self) -> Result<Vec<crate::domain::ClientSettingMetadata>, ClientSettingsError> {
            Ok(Vec::new())
        }
        fn get(&self, _key: &str) -> Result<ClientSettingValue, ClientSettingsError> {
            Ok(self
                .0
                .borrow()
                .clone()
                .unwrap_or(ClientSettingValue::Text(String::new())))
        }
        fn set(&self, key: &str, value: ClientSettingValue) -> Result<(), ClientSettingsError> {
            assert_eq!(key, KEY_LANGUAGE);
            self.0.replace(Some(value));
            Ok(())
        }
        fn has_user_value(&self, key: &str) -> Result<bool, ClientSettingsError> {
            assert_eq!(key, KEY_LANGUAGE);
            Ok(self.0.borrow().is_some())
        }
        fn subscribe(
            &self,
            _callback: crate::ports::ClientSettingsCallback,
        ) -> Result<Box<dyn crate::ports::ClientSettingsSubscription>, ClientSettingsError>
        {
            unreachable!()
        }
    }
    let unset = Store::default();
    assert_eq!(seed_spoken_language(&unset, "hi"), Ok(true));
    assert_eq!(
        unset.get(KEY_LANGUAGE),
        Ok(ClientSettingValue::Text("hi".to_owned()))
    );
    // Even an empty choice is the user's: "let the model decide".
    let chosen = Store(std::cell::RefCell::new(Some(ClientSettingValue::Text(
        String::new(),
    ))));
    assert_eq!(seed_spoken_language(&chosen, "hi"), Ok(false));
    assert_eq!(
        chosen.get(KEY_LANGUAGE),
        Ok(ClientSettingValue::Text(String::new()))
    );
}

#[test]
fn the_session_s_first_language_picks_the_model() {
    struct Session(&'static [&'static str], Option<&'static str>);
    impl myna_core::locale::LocaleSource for Session {
        fn language_names(&self) -> Vec<String> {
            self.0.iter().map(|name| (*name).to_owned()).collect()
        }
        fn account_language(&self) -> Option<String> {
            self.1.map(str::to_owned)
        }
    }
    let offered = |session: Session| {
        model_offer(&myna_core::locale::preferred_languages(&session), false).family
    };
    // LANGUAGE=cy:en is a Welsh speaker.
    assert_eq!(
        offered(Session(&["cy_GB.UTF-8", "cy_GB", "cy", "en", "C"], None)),
        ModelFamily::Whisper
    );
    assert_eq!(
        offered(Session(&["zh_CN.UTF-8", "zh_CN", "zh", "C"], None)),
        ModelFamily::FunAsr
    );
    assert_eq!(
        offered(Session(&["hi_IN.UTF-8", "hi_IN", "hi", "C"], None)),
        ModelFamily::IndicConformer
    );
    // LANG=C with no account language is English.
    assert_eq!(offered(Session(&["C"], None)), ModelFamily::Parakeet);
    assert_eq!(
        offered(Session(&["C"], Some("ja_JP.UTF-8"))),
        ModelFamily::FunAsr
    );
}

#[test]
fn a_set_up_installs_and_connects_the_offered_family() {
    for (preferred, snap) in [
        ("en_US", "myna-parakeet"),
        ("zh_CN", "myna-funasr"),
        ("hi_IN", "myna-indicconformer"),
        ("cy_GB", "myna-whisper"),
    ] {
        let offer = model_offer(&[preferred], false);
        assert_eq!(
            set_up_plan(&[ComponentId::Myna, ComponentId::Model], &offer),
            crate::ports::SetUpPlan {
                flag: false,
                installs: vec![MYNA_SNAP.to_owned(), snap.to_owned()],
                connect: Some(snap.to_owned()),
            },
            "{preferred}"
        );
    }
}

#[test]
fn every_family_is_sized_for_the_engine_it_will_pick() {
    let sizes = |family| {
        let (cpu, gpu) = (family_offer(family, false), family_offer(family, true));
        assert_eq!((cpu.family, gpu.family), (family, family));
        (
            (cpu.download_bytes, cpu.upper_bound),
            (gpu.download_bytes, gpu.upper_bound),
        )
    };
    assert_eq!(
        sizes(ModelFamily::Parakeet),
        ((775_593_984, false), (4_172_693_504, true))
    );
    assert_eq!(
        sizes(ModelFamily::Whisper),
        ((267_657_216, false), (1_401_434_112, true))
    );
    assert_eq!(
        sizes(ModelFamily::FunAsr),
        ((309_141_504, false), (309_141_504, false)),
        "FunASR runs on the CPU alone"
    );
    assert_eq!(
        sizes(ModelFamily::IndicConformer),
        ((218_222_592, false), (218_222_592, false)),
        "IndicConformer runs on the CPU alone"
    );
    assert_eq!(
        sizes(ModelFamily::Nemotron),
        ((849_002_496, false), (849_002_496, false)),
        "Nemotron runs on the CPU alone"
    );
}

#[test]
fn nemotron_language_selects_the_component_and_counts_both_downloads() {
    for language in [Some("de_DE.UTF-8"), Some("ja"), Some("auto"), None] {
        let offer = family_offer_for_language(ModelFamily::Nemotron, true, language);
        assert_eq!(offer.download_bytes, 1_679_548_416);
        assert!(!offer.upper_bound);
        let plan = set_up_plan(&[ComponentId::Model], &offer);
        assert_eq!(plan.installs, ["myna-nemotron+model-nemotron-3-5"]);
        assert_eq!(plan.connect.as_deref(), Some("myna-nemotron"));
    }
    let english = family_offer_for_language(ModelFamily::Nemotron, false, Some("en_US"));
    assert_eq!(english, family_offer(ModelFamily::Nemotron, false));
    assert_eq!(english.install_target(), "myna-nemotron");
}

#[test]
fn a_component_snapd_is_still_installing_shows_missing() {
    // A backend's slot is published before its install has fetched the
    // model, so discovery finds it half-way through the change.
    let found = with_extension(ComponentStatus::Active);
    let shown = while_installing(&found, &[ComponentId::Model]);
    assert_eq!(shown[2].state, ComponentState::Missing);
    assert!(!can_advance(Step::Components, &shown));
    assert!(!settled(&shown));
    assert_eq!(while_installing(&found, &[]), found);
    for index in [0, 1, 3] {
        assert_eq!(shown[index], found[index]);
    }
}

#[test]
fn only_the_app_and_the_model_are_installed_from_snapd() {
    let offer = model_offer(&["en"], false);
    assert_eq!(
        installs(ComponentId::Myna, &offer),
        Some((MYNA_SNAP, MYNA_DOWNLOAD_BYTES))
    );
    assert_eq!(
        installs(ComponentId::Model, &offer),
        Some(("myna-parakeet", offer.download_bytes))
    );
    assert_eq!(installs(ComponentId::UserDaemons, &offer), None);
    assert_eq!(installs(ComponentId::StatusSurface, &offer), None);
}

#[test]
fn the_steps_form_one_ordered_walk() {
    let mut step = Step::first();
    let mut walked = vec![step];
    while let Some(next) = step.next() {
        step = next;
        walked.push(step);
    }
    assert_eq!(
        walked,
        vec![Step::Welcome, Step::Components, Step::Shortcut]
    );
}
