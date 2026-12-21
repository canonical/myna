//! How a failed privileged step is worded in a failure report's details.

pub fn system_error_details(error: &crate::ports::SystemConfiguratorError) -> String {
    let message = match error {
        crate::ports::SystemConfiguratorError::Cancelled => {
            "privileged configuration was cancelled"
        }
        crate::ports::SystemConfiguratorError::AuthorizationDenied { message, .. }
        | crate::ports::SystemConfiguratorError::ValuesRejected { message, .. }
        | crate::ports::SystemConfiguratorError::Execution { message, .. } => message,
    };
    failure_details(error.step(), message)
}

/// Name the failed step as what it was, a command, a the runtime request or a
/// D-Bus call, then the message. Every field but the request and the call
/// flows through [`crate::diagnostics::redact_text`].
pub fn failure_details(step: Option<&crate::ports::FailedStep>, message: &str) -> String {
    let mut out = String::new();
    match step {
        Some(crate::ports::FailedStep::Command {
            executable,
            arguments,
            exit_status,
            stderr,
        }) => {
            out.push_str(&gettextrs::gettext("Executable:"));
            out.push(' ');
            out.push_str(&crate::diagnostics::redact_text(executable));
            out.push('\n');
            out.push_str(&gettextrs::gettext("Arguments:"));
            if arguments.is_empty() {
                out.push_str(" -");
            }
            for argument in arguments {
                out.push(' ');
                out.push_str(&crate::diagnostics::redact_text(argument));
            }
            out.push('\n');
            out.push_str(&gettextrs::gettext("Exit status:"));
            out.push(' ');
            match exit_status {
                Some(code) => out.push_str(&code.to_string()),
                None => out.push('-'),
            }
            out.push('\n');
            if !stderr.trim().is_empty() && stderr.trim() != message.trim() {
                out.push_str(&gettextrs::gettext("Standard error:"));
                out.push('\n');
                out.push_str(&crate::diagnostics::redact_text(stderr));
                out.push('\n');
            }
        }
        Some(crate::ports::FailedStep::Request {
            request,
            http_status,
        }) => {
            out.push_str(&gettextrs::gettext("Request:"));
            out.push(' ');
            // Built from API paths and provider names: nothing private.
            out.push_str(request);
            out.push('\n');
            if let Some(status) = http_status {
                out.push_str(&gettextrs::gettext("HTTP status:"));
                out.push(' ');
                out.push_str(&status.to_string());
                out.push('\n');
            }
        }
        Some(crate::ports::FailedStep::DBus { call }) => {
            out.push_str(&gettextrs::gettext("D-Bus call:"));
            out.push(' ');
            out.push_str(call);
            out.push('\n');
        }
        Some(crate::ports::FailedStep::Setting { key }) => {
            out.push_str(&gettextrs::gettext("Setting:"));
            out.push(' ');
            out.push_str(key);
            out.push('\n');
        }
        None => {}
    }
    let message = crate::diagnostics::redact_text(message);
    out.push_str(&gettextrs::gettext("Message:"));
    out.push(if message.contains('\n') { '\n' } else { ' ' });
    out.push_str(&message);
    out
}
