use crate::active_backend::SwitchPlan;
use crate::adapters::snap::snapd_client::{
    InterfaceAction, is_valid_slot_name, is_valid_snap_name,
};
use crate::command::CommandRequest;
use crate::ports::{SystemConfiguratorError, SystemConfiguratorFailure};

use super::interface_request;

const ALLOWED_PLUG: &str = "myna:backend";

/// Myna's user service. Restarting it through the user's own systemd needs
/// no authorization, where `snap restart` costs a second polkit prompt.
pub const MYNA_USER_UNIT: &str = "snap.myna.myna.service";

fn privileged_snap_request(action: &str, slot: String) -> CommandRequest {
    CommandRequest::new(
        "snap".to_owned(),
        vec![action.to_owned(), ALLOWED_PLUG.to_owned(), slot],
    )
}

pub fn myna_restart_request() -> CommandRequest {
    CommandRequest::new(
        "systemctl".to_owned(),
        vec![
            "--user".to_owned(),
            "restart".to_owned(),
            MYNA_USER_UNIT.to_owned(),
        ],
    )
}

/// The commands a switch runs: each stray's disconnect, the connect, then
/// Myna's restart. A plan that connects nothing runs nothing.
pub fn switch_requests(plan: &SwitchPlan) -> Vec<CommandRequest> {
    if !plan.connects() {
        return Vec::new();
    }
    let mut requests: Vec<CommandRequest> = plan
        .strays()
        .iter()
        .map(|backend| privileged_snap_request("disconnect", backend.slot()))
        .collect();
    requests.push(privileged_snap_request("connect", plan.selected().slot()));
    requests.push(myna_restart_request());
    requests
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SwitchStep {
    Interface {
        request: CommandRequest,
        action: InterfaceAction,
    },
    Restart {
        request: CommandRequest,
    },
}

/// Ensure every operation matches the exact allowlist for the direct snapd
/// adapter: ordered `snap disconnect` calls, exactly one `snap connect`, and a
/// final exact restart of Myna's user service. Anything else is refused before
/// we open a socket.
#[expect(
    clippy::result_large_err,
    reason = "SystemConfiguratorFailure is a cold error-path type returned to the UI"
)]
pub(super) fn validate_switch_plan(
    plan: &SwitchPlan,
) -> Result<Vec<SwitchStep>, SystemConfiguratorFailure> {
    validate_switch_requests(&switch_requests(plan))
}

#[expect(
    clippy::result_large_err,
    reason = "SystemConfiguratorFailure is a cold error-path type returned to the UI"
)]
pub(super) fn validate_switch_requests(
    requests: &[CommandRequest],
) -> Result<Vec<SwitchStep>, SystemConfiguratorFailure> {
    let Some(last_operation) = requests.last() else {
        return Ok(Vec::new());
    };

    let mut result = Vec::with_capacity(requests.len());
    for request in requests {
        let step = validate_operation(request).map_err(|message| {
            SystemConfiguratorFailure::new(
                Vec::new(),
                SystemConfiguratorError::request_execution(
                    interface_request(request),
                    None,
                    message,
                ),
            )
        })?;
        result.push(step);
    }

    let connect_index = single_step_index(
        &result,
        last_operation,
        |step| {
            matches!(
                step,
                SwitchStep::Interface {
                    action: InterfaceAction::Connect { .. },
                    ..
                }
            )
        },
        "switch plan is missing the final connect",
        "switch plan must contain exactly one connect",
    )?;
    let restart_index = single_step_index(
        &result,
        last_operation,
        |step| matches!(step, SwitchStep::Restart { .. }),
        "switch plan is missing the final restart",
        "duplicate restart in switch plan",
    )?;

    let restart_op = result
        .get(restart_index)
        .map_or(last_operation, request_for_step);
    if restart_index <= connect_index {
        return Err(invalid_switch_plan(
            restart_op,
            "restart must follow the final connect",
        ));
    }
    if restart_index != result.len() - 1 {
        return Err(invalid_switch_plan(
            restart_op,
            "restart must be the final switch operation",
        ));
    }
    if let Some((_, step)) = result
        .iter()
        .enumerate()
        .skip(connect_index + 1)
        .take(restart_index - connect_index - 1)
        .find(|(_, step)| {
            matches!(
                step,
                SwitchStep::Interface {
                    action: InterfaceAction::Disconnect { .. },
                    ..
                }
            )
        })
    {
        return Err(invalid_switch_plan(
            request_for_step(step),
            "disconnect cannot follow connect",
        ));
    }
    Ok(result)
}

#[expect(
    clippy::result_large_err,
    reason = "SystemConfiguratorFailure is a cold error-path type returned to the UI"
)]
fn single_step_index(
    steps: &[SwitchStep],
    fallback: &CommandRequest,
    predicate: impl Fn(&SwitchStep) -> bool,
    missing_message: &str,
    duplicate_message: &str,
) -> Result<usize, SystemConfiguratorFailure> {
    let indices: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| predicate(step).then_some(index))
        .collect();
    match indices.as_slice() {
        [] => Err(invalid_switch_plan(fallback, missing_message)),
        [only] => Ok(*only),
        [_, duplicate, ..] => {
            let op = steps.get(*duplicate).map_or(fallback, request_for_step);
            Err(invalid_switch_plan(op, duplicate_message))
        }
    }
}

pub(super) fn validate_operation(request: &CommandRequest) -> Result<SwitchStep, String> {
    if request.executable() == "systemctl" {
        if request != &myna_restart_request() {
            return Err("restart must be exactly Myna's user service".to_owned());
        }
        return Ok(SwitchStep::Restart {
            request: request.clone(),
        });
    }
    if request.executable() != "snap" {
        return Err(format!(
            "unexpected executable in switch plan: {}",
            request.executable()
        ));
    }
    let args = request.arguments();
    match args.first().map(String::as_str) {
        Some("connect" | "disconnect") => {
            let [verb, plug, target] = args else {
                return Err(format!(
                    "switch plan operation must have 3 arguments, got {}",
                    args.len()
                ));
            };
            if plug != ALLOWED_PLUG {
                return Err(format!("unexpected plug {plug}"));
            }
            let (backend, slot) = target
                .split_once(':')
                .ok_or_else(|| format!("malformed slot {target}"))?;
            if !is_valid_snap_name(backend) {
                return Err(format!("invalid backend snap name: {backend}"));
            }
            if !is_valid_slot_name(slot) {
                return Err(format!("invalid backend slot name: {slot}"));
            }
            let action = match verb.as_str() {
                "connect" => InterfaceAction::Connect {
                    backend_snap: backend.to_owned(),
                    backend_slot: slot.to_owned(),
                },
                "disconnect" => InterfaceAction::Disconnect {
                    backend_snap: backend.to_owned(),
                    backend_slot: slot.to_owned(),
                },
                _ => unreachable!(),
            };
            Ok(SwitchStep::Interface {
                request: request.clone(),
                action,
            })
        }
        Some(other) => Err(format!("unknown snap action {other}")),
        None => Err("switch plan operation has no arguments".to_owned()),
    }
}

fn invalid_switch_plan(request: &CommandRequest, message: &str) -> SystemConfiguratorFailure {
    SystemConfiguratorFailure::new(
        Vec::new(),
        SystemConfiguratorError::request_execution(interface_request(request), None, message),
    )
}

fn request_for_step(step: &SwitchStep) -> &CommandRequest {
    match step {
        SwitchStep::Interface { request, .. } | SwitchStep::Restart { request } => request,
    }
}
