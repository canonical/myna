//! Starting at login for a Flatpak: the Background portal's autostart.
//!
//! A Flatpak has no systemd unit to enable, so the daemon asks the desktop
//! once, through `org.freedesktop.portal.Background`, to run it at login; the
//! desktop's own permission dialog is the user's answer, which the daemon
//! remembers (granted or declined) and never asks again. It never starts the
//! portal: at login the daemon is up before the desktop's display is, and a
//! call then starts the portal too early (see `shortcut::portal`), so a start
//! with no portal on the bus asks nothing and the next one does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::shortcut::portal::{RequestProxy, marker_path, request_path, token};

const PORTAL_NAME: &str = "org.freedesktop.portal.Desktop";
const MARKER_FILE: &str = "portal-autostart";
/// The permission dialog waits for a person.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);

#[zbus::proxy(
    interface = "org.freedesktop.portal.Background",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait Background {
    fn request_background(
        &self,
        parent_window: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
}

/// What the portal answered, kept so it is asked once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Granted,
    Declined,
}

impl Answer {
    fn word(self) -> &'static str {
        match self {
            Self::Granted => "granted\n",
            Self::Declined => "declined\n",
        }
    }
}

fn marker() -> Option<PathBuf> {
    marker_path().map(|path| path.with_file_name(MARKER_FILE))
}

/// The command the portal's autostart entry runs: this process's own
/// arguments, as the app was started with them.
pub fn commandline(args: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut args = args.into_iter();
    args.next();
    std::iter::once("myna-desktop".to_owned())
        .chain(args)
        .collect()
}

/// What asking came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// An earlier start already asked and kept the answer.
    Remembered,
    /// No portal is on the bus (yet): nothing was asked, the next start asks.
    NoPortal,
    /// The portal answered and the answer is kept.
    Answered(Answer),
    /// The portal could not be asked or did not answer.
    Failed(String),
}

/// Ask the portal to start `commandline` at login, once.
pub async fn request_once(commandline: Vec<String>) {
    let Some(marker) = marker() else { return };
    if marker.exists() {
        return;
    }
    let connection = match Connection::session().await {
        Ok(connection) => connection,
        Err(error) => {
            myna_core::info_log!("autostart", "no session bus: {error}");
            return;
        }
    };
    match request_once_on(&connection, &marker, &commandline).await {
        Outcome::Answered(answer) => {
            myna_core::info_log!("autostart", "the portal answered: {}", answer.word().trim());
        }
        Outcome::Failed(error) => {
            myna_core::info_log!("autostart", "the portal gave no answer: {error}");
        }
        Outcome::Remembered | Outcome::NoPortal => {}
    }
}

/// [`request_once`] on `connection`, remembering the answer in `marker`.
pub async fn request_once_on(
    connection: &Connection,
    marker: &Path,
    commandline: &[String],
) -> Outcome {
    if marker.exists() {
        return Outcome::Remembered;
    }
    match ask(connection, commandline).await {
        Ok(None) => Outcome::NoPortal,
        Ok(Some(answer)) => {
            let written = marker
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(marker, answer.word()));
            match written {
                Ok(()) => Outcome::Answered(answer),
                Err(error) => Outcome::Failed(format!("cannot remember the answer: {error}")),
            }
        }
        Err(error) => Outcome::Failed(error),
    }
}

async fn ask(connection: &Connection, commandline: &[String]) -> Result<Option<Answer>, String> {
    let dbus = zbus::fdo::DBusProxy::new(connection)
        .await
        .map_err(|e| e.to_string())?;
    let name = zbus::names::BusName::try_from(PORTAL_NAME).map_err(|e| e.to_string())?;
    if !dbus.name_has_owner(name).await.map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let token = token("bg");
    let expected = request_path(connection, &token);
    let request = RequestProxy::builder(connection)
        .path(expected.as_str())
        .map_err(|e| e.to_string())?
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let mut responses = request
        .receive_response()
        .await
        .map_err(|e| e.to_string())?;
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("reason", Value::from("Dictation shortcut and daemon"));
    options.insert("autostart", Value::from(true));
    options.insert("background", Value::from(true));
    options.insert("commandline", Value::from(commandline.to_vec()));
    BackgroundProxy::new(connection)
        .await
        .map_err(|e| e.to_string())?
        .request_background("", options)
        .await
        .map_err(|e| e.to_string())?;
    let signal = myna_clock::timeout(ANSWER_TIMEOUT, responses.next())
        .await
        .map_err(|e| format!("nobody answered the permission dialog: {e}"))?
        .ok_or("the portal closed the request without a response")?;
    let args = signal.args().map_err(|e| e.to_string())?;
    let results: &HashMap<String, OwnedValue> = &args.results;
    let autostart = results
        .get("autostart")
        .and_then(|value| bool::try_from(value).ok())
        .unwrap_or(false);
    Ok(Some(if args.response == 0 && autostart {
        Answer::Granted
    } else {
        Answer::Declined
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_the_app_started_the_way_it_was() {
        let started =
            ["/app/bin/myna-desktop", "--spawn-providers", "/app/engines"].map(str::to_owned);
        assert_eq!(
            commandline(started),
            ["myna-desktop", "--spawn-providers", "/app/engines"]
        );
        assert_eq!(
            commandline(["/x/myna-desktop".to_owned()]),
            ["myna-desktop"]
        );
    }

    #[test]
    fn the_answers_are_remembered_by_name() {
        assert_ne!(Answer::Granted.word(), Answer::Declined.word());
    }
}
