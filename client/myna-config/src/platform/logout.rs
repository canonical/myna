//! Each desktop's session manager, asked to log the user out with its own
//! confirmation.

use async_trait::async_trait;
use gio::glib::{self, Variant};
use gio::prelude::*;
use myna_platform::logout::{Logout, LogoutError};

/// How long the session manager has to take the request. The user's answer
/// to its confirmation is not waited for.
const CALL_TIMEOUT_MS: i32 = 5_000;

/// One D-Bus method that opens a session manager's logout.
#[derive(Debug)]
pub struct SessionLogout {
    service: &'static str,
    path: &'static str,
    interface: &'static str,
    method: &'static str,
    parameters: Variant,
    connection: Option<gio::DBusConnection>,
}

impl SessionLogout {
    /// `org.gnome.SessionManager.Logout(0)`: mode 0 is normal, which asks.
    /// 1 skips the prompt and 2 forces the logout past inhibitors.
    pub fn gnome() -> Self {
        Self::new(
            "org.gnome.SessionManager",
            "/org/gnome/SessionManager",
            "org.gnome.SessionManager",
            "Logout",
            (0u32,).to_variant(),
        )
    }

    /// Plasma's own logout dialog, as the application launcher opens it.
    pub fn kde() -> Self {
        Self::new(
            "org.kde.LogoutPrompt",
            "/LogoutPrompt",
            "org.kde.LogoutPrompt",
            "promptLogout",
            ().to_variant(),
        )
    }

    /// `Logout(show_dialog, allow_save)`: with its dialog.
    pub fn xfce() -> Self {
        Self::new(
            "org.xfce.SessionManager",
            "/org/xfce/SessionManager",
            "org.xfce.Session.Manager",
            "Logout",
            (true, true).to_variant(),
        )
    }

    fn new(
        service: &'static str,
        path: &'static str,
        interface: &'static str,
        method: &'static str,
        parameters: Variant,
    ) -> Self {
        Self {
            service,
            path,
            interface,
            method,
            parameters,
            connection: None,
        }
    }

    /// On `connection`, a peer-to-peer one in tests.
    #[must_use]
    pub fn on(mut self, connection: gio::DBusConnection) -> Self {
        self.connection = Some(connection);
        self
    }
}

#[async_trait(?Send)]
impl Logout for SessionLogout {
    async fn log_out(&self) -> Result<(), LogoutError> {
        let failed = |error: glib::Error| LogoutError(error.message().to_owned());
        let connection = match &self.connection {
            Some(connection) => connection.clone(),
            None => gio::bus_get_future(gio::BusType::Session)
                .await
                .map_err(failed)?,
        };
        connection
            .call_future(
                connection
                    .flags()
                    .contains(gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION)
                    .then_some(self.service),
                self.path,
                self.interface,
                self.method,
                Some(&self.parameters),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                CALL_TIMEOUT_MS,
            )
            .await
            .map(|_| ())
            .map_err(failed)
    }
}
