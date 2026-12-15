//! GIO/GLib session locale source backed by `g_get_language_names()` and
//! `AccountsService` over D-Bus.

use gio::glib;
use gio::prelude::*;
use myna_core::locale::LocaleSource;

/// The running session's locale and the account's `AccountsService` record.
/// Under `LANG=C` it makes blocking system-bus calls (up to ~2 s), so keep it
/// off the GTK main thread.
pub struct SystemLocale {
    accounts_bus: Box<dyn Fn() -> Option<gio::DBusConnection>>,
}

impl std::fmt::Debug for SystemLocale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemLocale").finish_non_exhaustive()
    }
}

impl Default for SystemLocale {
    fn default() -> Self {
        Self {
            accounts_bus: Box::new(|| {
                gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()
            }),
        }
    }
}

impl LocaleSource for SystemLocale {
    fn language_names(&self) -> Vec<String> {
        glib::language_names()
            .into_iter()
            .map(String::from)
            .collect()
    }

    fn account_language(&self) -> Option<String> {
        accounts_service_language(&(self.accounts_bus)()?, glib::user_name().to_str()?)
    }
}

const ACCOUNTS_SERVICE: &str = "org.freedesktop.Accounts";
const ACCOUNTS_TIMEOUT_MS: i32 = 1_000;

fn accounts_service_language(bus: &gio::DBusConnection, user: &str) -> Option<String> {
    let call =
        |path: &str, interface: &str, method: &str, arguments: glib::Variant, reply: &str| {
            bus.call_sync(
                Some(ACCOUNTS_SERVICE),
                path,
                interface,
                method,
                Some(&arguments),
                Some(glib::VariantTy::new(reply).ok()?),
                gio::DBusCallFlags::NONE,
                ACCOUNTS_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .ok()
        };
    let (user_path,) = call(
        "/org/freedesktop/Accounts",
        ACCOUNTS_SERVICE,
        "FindUserByName",
        (user,).to_variant(),
        "(o)",
    )?
    .get::<(glib::variant::ObjectPath,)>()?;
    let (language,) = call(
        user_path.as_str(),
        "org.freedesktop.DBus.Properties",
        "Get",
        ("org.freedesktop.Accounts.User", "Language").to_variant(),
        "(v)",
    )?
    .get::<(glib::Variant,)>()?;
    language
        .get::<String>()
        .filter(|language| !language.is_empty())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn the_session_lists_what_glib_lists() {
        let names = SystemLocale::default().language_names();
        assert_eq!(names.last().map(String::as_str), Some("C"));
    }

    const ACCOUNTS_XML: &str = "<node>\
  <interface name='org.freedesktop.Accounts'>\
    <method name='FindUserByName'>\
      <arg name='name' type='s' direction='in'/>\
      <arg name='user' type='o' direction='out'/>\
    </method>\
  </interface>\
  <interface name='org.freedesktop.Accounts.User'>\
    <property name='Language' type='s' access='read'/>\
  </interface>\
</node>";

    /// A connection to a stand-in `AccountsService` over a socket pair, no
    /// bus involved. It knows one user, whose language is `language`;
    /// `None` serves nothing at all.
    fn accounts_service(user: &str, language: Option<&'static str>) -> gio::DBusConnection {
        let user = user.to_owned();
        let (client, server) = UnixStream::pair().unwrap();
        let guid = gio::dbus_generate_guid();
        std::thread::spawn(move || {
            let context = glib::MainContext::new();
            let main_loop = glib::MainLoop::new(Some(&context), false);
            context
                .with_thread_default(|| {
                    let stream = gio::Socket::from_fd(server.into())
                        .unwrap()
                        .connection_factory_create_connection();
                    let connection = gio::DBusConnection::new_sync(
                        &stream,
                        Some(&guid),
                        gio::DBusConnectionFlags::AUTHENTICATION_SERVER
                            | gio::DBusConnectionFlags::DELAY_MESSAGE_PROCESSING,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                    let _objects = language.map(|language| serve(&connection, user, language));
                    connection.start_message_processing();
                    main_loop.run();
                })
                .unwrap();
        });
        let stream = gio::Socket::from_fd(client.into())
            .unwrap()
            .connection_factory_create_connection();
        gio::DBusConnection::new_sync(
            &stream,
            None,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }

    fn serve(
        connection: &gio::DBusConnection,
        user: String,
        language: &'static str,
    ) -> Vec<gio::RegistrationId> {
        let node = gio::DBusNodeInfo::for_xml(ACCOUNTS_XML).unwrap();
        let accounts = connection
            .register_object(
                "/org/freedesktop/Accounts",
                &node.lookup_interface("org.freedesktop.Accounts").unwrap(),
            )
            .method_call(move |_, _, _, _, _, parameters, invocation| {
                match parameters.get::<(String,)>() {
                    Some((name,)) if name == user => {
                        let path = glib::variant::ObjectPath::try_from(
                            "/org/freedesktop/Accounts/User1000".to_owned(),
                        )
                        .unwrap();
                        invocation.return_value(Some(&(path,).to_variant()));
                    }
                    _ => invocation
                        .return_dbus_error("org.freedesktop.Accounts.Error.Failed", "no such user"),
                }
            })
            .build()
            .unwrap();
        let user = connection
            .register_object(
                "/org/freedesktop/Accounts/User1000",
                &node
                    .lookup_interface("org.freedesktop.Accounts.User")
                    .unwrap(),
            )
            .property(move |_, _, _, _, _| language.to_variant())
            .build()
            .unwrap();
        vec![accounts, user]
    }

    #[test]
    fn accounts_service_answers_the_users_language() {
        let bus = accounts_service("ada", Some("fr_FR.UTF-8"));
        assert_eq!(
            accounts_service_language(&bus, "ada").as_deref(),
            Some("fr_FR.UTF-8")
        );
    }

    #[test]
    fn an_unset_account_language_reads_as_none() {
        let bus = accounts_service("ada", Some(""));
        assert_eq!(accounts_service_language(&bus, "ada"), None);
    }

    #[test]
    fn an_unknown_user_reads_as_none() {
        let bus = accounts_service("ada", Some("fr_FR"));
        assert_eq!(accounts_service_language(&bus, "grace"), None);
    }

    #[test]
    fn a_missing_accounts_service_reads_as_none() {
        let bus = accounts_service("ada", None);
        assert_eq!(accounts_service_language(&bus, "ada"), None);
    }

    #[test]
    fn the_system_asks_accounts_service_about_the_running_user() {
        let user = glib::user_name().into_string().unwrap();
        let bus = accounts_service(&user, Some("ko_KR.UTF-8"));
        let system = SystemLocale {
            accounts_bus: Box::new(move || Some(bus.clone())),
        };
        assert!(format!("{system:?}").contains("SystemLocale"));
        assert_eq!(system.account_language().as_deref(), Some("ko_KR.UTF-8"));

        let without_bus = SystemLocale {
            accounts_bus: Box::new(|| None),
        };
        assert_eq!(without_bus.account_language(), None);
    }
}
