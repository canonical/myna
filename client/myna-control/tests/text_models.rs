//! `TextModels` followed on a private bus: nothing while no daemon runs,
//! its value once one comes, and each change it signals.

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::glib::{self, Variant};
use gio::prelude::*;
use myna_control::text_models::{follow_on, follow_property_on, scan_on};
use myna_freedesktop::testing::{bus, connect_to, on_own_context, serve_as};

const NAME: &str = "com.canonical.Myna.Dictation";
const PATH: &str = "/com/canonical/Myna/Dictation";
const XML: &str = "<node>\
  <interface name='com.canonical.Myna.Dictation'>\
    <property name='TextModels' type='s' access='read'/>\
    <method name='Change'/>\
  </interface>\
</node>";
const FIRST: &str = r#"[{"provider":"myna-text"}]"#;
const SECOND: &str = r#"[{"provider":"myna-translation"}]"#;

fn serve(address: &str, ready: std::sync::mpsc::Sender<()>) {
    serve_as(address, NAME, ready, |connection| {
        let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
        let emitter = connection.clone();
        connection
            .register_object(PATH, &node.lookup_interface(NAME).unwrap())
            .property(|_, _, _, _, _| FIRST.to_variant())
            .method_call(move |_, _, _, _, _, _, invocation| {
                let changed = glib::VariantDict::new(None);
                changed.insert_value("TextModels", &SECOND.to_variant());
                let parameters = Variant::tuple_from_iter([
                    NAME.to_variant(),
                    changed.end(),
                    Vec::<String>::new().to_variant(),
                ]);
                emitter
                    .emit_signal(
                        None,
                        PATH,
                        "org.freedesktop.DBus.Properties",
                        "PropertiesChanged",
                        Some(&parameters),
                    )
                    .unwrap();
                invocation.return_value(None);
            })
            .build()
            .unwrap();
    });
}

fn until(seen: &RefCell<Vec<Vec<String>>>, snaps: &[&str]) {
    let context = glib::MainContext::ref_thread_default();
    let deadline = Instant::now() + Duration::from_secs(5);
    while seen.borrow().last().map(Vec::as_slice)
        != Some(&snaps.iter().map(ToString::to_string).collect::<Vec<_>>()[..])
    {
        assert!(
            Instant::now() < deadline,
            "saw {:?}, waited for {snaps:?}",
            seen.borrow()
        );
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn the_daemons_models_are_followed_as_it_comes_and_changes() {
    on_own_context(|| {
        let (_bus, address) = bus();
        let client = connect_to(&address);
        let seen = Rc::new(RefCell::new(Vec::new()));
        glib::MainContext::ref_thread_default().spawn_local({
            let (client, seen) = (client.clone(), Rc::clone(&seen));
            async move {
                follow_on(&client, move |served| {
                    seen.borrow_mut()
                        .push(served.into_iter().map(|s| s.provider).collect());
                })
                .await;
            }
        });
        until(&seen, &[]);

        let (ready, owned) = std::sync::mpsc::channel();
        let server = address.clone();
        std::thread::spawn(move || serve(&server, ready));
        owned.recv().unwrap();
        until(&seen, &["myna-text"]);

        client
            .call_sync(
                Some(NAME),
                PATH,
                NAME,
                "Change",
                None,
                None,
                gio::DBusCallFlags::NONE,
                5_000,
                gio::Cancellable::NONE,
            )
            .unwrap();
        until(&seen, &["myna-translation"]);
    });
}

#[test]
fn a_reappearing_daemon_is_scanned_on_the_followers_private_bus() {
    on_own_context(|| {
        let (_bus, address) = bus();
        let client = connect_to(&address);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let context = glib::MainContext::ref_thread_default();
        let follower = context.spawn_local({
            let seen = Rc::clone(&seen);
            async move {
                follow_property_on(&client, "ModelEngines", move |json| {
                    seen.borrow_mut().push(json);
                })
                .await;
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.borrow().is_empty() {
            assert!(Instant::now() < deadline, "follower did not start");
            context.iteration(false);
        }
        assert_eq!(seen.borrow().last(), Some(&None));

        let (calls, received) = std::sync::mpsc::channel();
        let (ready, owned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            serve_as(&address, NAME, ready, move |connection| {
                let node = gio::DBusNodeInfo::for_xml(
                    "<node><interface name='com.canonical.Myna.Dictation'>\
                     <property name='ModelEngines' type='s' access='read'/>\
                     <method name='ScanTextModels'/><method name='ScanModelEngines'/>\
                     </interface></node>",
                )
                .unwrap();
                connection
                    .register_object(PATH, &node.lookup_interface(NAME).unwrap())
                    .property(|_, _, _, _, _| "[]".to_variant())
                    .method_call(move |_, _, _, _, method, _, invocation| {
                        calls.send(method.to_owned()).unwrap();
                        invocation.return_value(None);
                    })
                    .build()
                    .unwrap();
            });
        });
        owned.recv().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut methods = Vec::new();
        while methods.len() < 2 {
            methods.extend(received.try_iter());
            assert!(Instant::now() < deadline, "private bus saw {methods:?}");
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(methods, ["ScanTextModels", "ScanModelEngines"]);
        follower.abort();
    });
}

#[test]
fn opening_and_focus_request_both_catalogs_without_activating_a_daemon() {
    on_own_context(|| {
        let (_bus, address) = bus();
        let client = connect_to(&address);
        // No daemon is normal, not a reason to activate it.
        glib::MainContext::ref_thread_default().block_on(scan_on(&client));
        let (calls, received) = std::sync::mpsc::channel();
        let (ready, owned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            serve_as(&address, NAME, ready, move |connection| {
                let node = gio::DBusNodeInfo::for_xml(
                    "<node><interface name='com.canonical.Myna.Dictation'>\
                     <method name='ScanTextModels'/><method name='ScanModelEngines'/>\
                     </interface></node>",
                )
                .unwrap();
                connection
                    .register_object(PATH, &node.lookup_interface(NAME).unwrap())
                    .method_call(move |_, _, _, _, method, _, invocation| {
                        calls.send(method.to_owned()).unwrap();
                        invocation.return_value(None);
                    })
                    .build()
                    .unwrap();
            });
        });
        owned.recv().unwrap();
        for _ in 0..2 {
            glib::MainContext::ref_thread_default().block_on(scan_on(&client));
            assert_eq!(
                received.recv_timeout(Duration::from_secs(5)).unwrap(),
                "ScanTextModels"
            );
            assert_eq!(
                received.recv_timeout(Duration::from_secs(5)).unwrap(),
                "ScanModelEngines"
            );
        }
    });
}
