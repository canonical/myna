//! Each desktop's logout request against a stand-in session manager on a
//! private peer-to-peer connection.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers"
)]

use std::cell::RefCell;
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use gio::glib::{MainContext, Variant};
use gio::prelude::*;
use myna_config::platform::logout::SessionLogout;
use myna_platform::logout::Logout;

/// What a stand-in manager serves: where, which method, its in-arguments.
struct Manager {
    path: &'static str,
    interface: &'static str,
    method: &'static str,
    arguments: &'static str,
}

const GNOME: Manager = Manager {
    path: "/org/gnome/SessionManager",
    interface: "org.gnome.SessionManager",
    method: "Logout",
    arguments: "<arg type='u' direction='in'/>",
};
const KDE: Manager = Manager {
    path: "/LogoutPrompt",
    interface: "org.kde.LogoutPrompt",
    method: "promptLogout",
    arguments: "",
};
const XFCE: Manager = Manager {
    path: "/org/xfce/SessionManager",
    interface: "org.xfce.Session.Manager",
    method: "Logout",
    arguments: "<arg type='b' direction='in'/><arg type='b' direction='in'/>",
};

fn wrap(stream: UnixStream) -> gio::IOStream {
    let socket = gio::Socket::from_fd(stream.into()).expect("wrap the socket");
    socket.connection_factory_create_connection().upcast()
}

/// A client connection to a manager that records each call's arguments and
/// answers with `refusal`, if given. The server end stays alive in the
/// returned tuple.
fn serve(
    manager: &Manager,
    refusal: Option<&'static str>,
) -> (
    gio::DBusConnection,
    gio::DBusConnection,
    Rc<RefCell<Vec<Variant>>>,
) {
    let (client, server) = UnixStream::pair().expect("socket pair");
    let guid = gio::dbus_generate_guid();
    let context = MainContext::ref_thread_default();
    let (client, server) = context.block_on(async {
        let server = context.spawn_local(gio::DBusConnection::new_future(
            &wrap(server),
            Some(&guid),
            gio::DBusConnectionFlags::AUTHENTICATION_SERVER
                | gio::DBusConnectionFlags::AUTHENTICATION_ALLOW_ANONYMOUS,
            None,
        ));
        let client = gio::DBusConnection::new_future(
            &wrap(client),
            None,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
            None,
        )
        .await;
        (
            client.expect("client end"),
            server.await.unwrap().expect("server end"),
        )
    });
    let xml = format!(
        "<node><interface name='{}'><method name='{}'>{}</method></interface></node>",
        manager.interface, manager.method, manager.arguments
    );
    let interface = gio::DBusNodeInfo::for_xml(&xml)
        .unwrap()
        .lookup_interface(manager.interface)
        .unwrap();
    let calls: Rc<RefCell<Vec<Variant>>> = Rc::default();
    let recorded = Rc::clone(&calls);
    server
        .register_object(manager.path, &interface)
        .method_call(move |_, _, _, _, _, parameters, invocation| {
            recorded.borrow_mut().push(parameters);
            match refusal {
                Some(message) => invocation.return_dbus_error("org.example.Refused", message),
                None => invocation.return_value(None),
            }
        })
        .build()
        .expect("register the stand-in manager");
    (client, server, calls)
}

fn log_out(
    logout: fn() -> SessionLogout,
    manager: &Manager,
    refusal: Option<&'static str>,
) -> (Result<(), String>, Vec<String>) {
    let context = MainContext::new();
    context
        .with_thread_default(|| {
            let (client, _server, calls) = serve(manager, refusal);
            let outcome = MainContext::ref_thread_default()
                .block_on(logout().on(client).log_out())
                .map_err(|error| error.0);
            let sent = calls
                .borrow()
                .iter()
                .map(|call| call.print(true).to_string())
                .collect();
            (outcome, sent)
        })
        .expect("own the test's context")
}

#[test]
fn gnome_asks_in_normal_mode_which_confirms() {
    assert_eq!(
        log_out(SessionLogout::gnome, &GNOME, None),
        (Ok(()), vec!["(uint32 0,)".to_owned()])
    );
}

#[test]
fn plasma_opens_its_logout_prompt() {
    assert_eq!(
        log_out(SessionLogout::kde, &KDE, None),
        (Ok(()), vec!["()".to_owned()])
    );
}

#[test]
fn xfce_asks_with_its_dialog() {
    assert_eq!(
        log_out(SessionLogout::xfce, &XFCE, None),
        (Ok(()), vec!["(true, true)".to_owned()])
    );
}

#[test]
fn a_manager_that_refuses_says_why() {
    let (outcome, _) = log_out(SessionLogout::gnome, &GNOME, Some("no session"));
    assert!(outcome.unwrap_err().contains("no session"));
}
