#![expect(clippy::unwrap_used, reason = "integration test helpers")]
//! Alone in its own test binary, hence its own process: it iterates the
//! process-wide default main context, which runs the sources of every keyfile
//! backend made on a thread with no context of its own, on this thread. GIO's
//! keyfile backend is not thread-safe, so beside other tests those backends
//! lose writes (a `get` right after a `set` answers the old value).

use std::time::{Duration, Instant};

use common::{TestFiles, real_schema_source};
use gio::glib;
use myna_control::adapters::client_settings::GioClientSettings;
use myna_control::domain::ClientSettingValue;
use myna_control::myna_settings::{MynaSettingsController, PersistenceWriter};
use myna_control::ports::ClientSettings;

mod common;

/// The worker writes while another backend on the same file changes it, the
/// shape of Settings starting up: every backend reloads on each change, and
/// the worker's must do so on the worker's thread, not the main one.
#[test]
fn the_writer_keeps_writing_while_another_backend_changes_the_file() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let files = TestFiles::new("writer-and-reloads");
            let schema_dir = files.0.join("schemas");
            let keyfile = files.0.join("settings/keyfile");
            let source = real_schema_source(&files);
            let controller = MynaSettingsController::load(std::rc::Rc::new(
                GioClientSettings::open_with_source(&source, &keyfile).unwrap(),
            ));
            let other = GioClientSettings::open_with_source(&source, &keyfile).unwrap();
            let writer = PersistenceWriter::spawn({
                let keyfile = keyfile.clone();
                move || {
                    let source =
                        gio::SettingsSchemaSource::from_directory(&schema_dir, None, false)
                            .unwrap();
                    GioClientSettings::open_with_source(&source, &keyfile)
                }
            });

            let rounds = 400;
            let mut jobs = Vec::new();
            for round in 0..rounds {
                let mode = if round % 2 == 0 { "batch" } else { "streaming" };
                let style = if round % 2 == 0 { "ribbon" } else { "bar" };
                let request = controller
                    .set("streaming-mode", ClientSettingValue::Choice(mode.into()))
                    .unwrap();
                jobs.push((request.clone(), writer.submit(request).unwrap()));
                // A short-lived backend, as each page opens its own.
                GioClientSettings::open_with_source(&source, &keyfile)
                    .unwrap()
                    .set("hud-style", ClientSettingValue::Choice(style.into()))
                    .unwrap();
                while context.iteration(false) {}
                // Where a backend without a context of its own is watched.
                while glib::MainContext::default().iteration(false) {}
            }
            for (request, job) in jobs {
                controller.complete(request, job.wait());
            }

            // Two backends writing without having reloaded each other can
            // overwrite one another's last key: GLib's own last-writer-wins.
            // Once the burst is over a write must land and survive.
            let request = controller
                .set("streaming-mode", ClientSettingValue::Choice("batch".into()))
                .unwrap();
            let job = writer.submit(request.clone()).unwrap();
            controller.complete(request, job.wait());
            let deadline = Instant::now() + Duration::from_secs(5);
            while other.get("streaming-mode").unwrap() != ClientSettingValue::Choice("batch".into())
                && Instant::now() < deadline
            {
                while context.iteration(false) {}
                std::thread::sleep(Duration::from_millis(10));
            }
            other
                .set("hud-style", ClientSettingValue::Choice("vumeter".into()))
                .unwrap();
            drop(writer);

            let reopened = GioClientSettings::open_with_source(&source, &keyfile).unwrap();
            assert_eq!(
                reopened.get("streaming-mode").unwrap(),
                ClientSettingValue::Choice("batch".into()),
                "the writer's last write was lost"
            );
            assert_eq!(
                reopened.get("hud-style").unwrap(),
                ClientSettingValue::Choice("vumeter".into())
            );
        })
        .unwrap();
}
