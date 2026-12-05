//! Running live captions from Settings: the switch on a captions setup, the
//! daemon's word on how each one is doing (its `Captions` property) and the
//! button that opens the caption window.
//!
//! A captions setup runs while its id is in `enabled-caption-graphs`; the
//! daemon starts and stops it as the list changes. Everything but the
//! switch and the D-Bus follower is GTK-free.

use std::rc::Rc;

use gio::glib;
use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use myna_core::graphs::{
    Graph, Source, KEY_CAPTIONS_ANNOUNCE, KEY_CAPTIONS_SHOWN, KEY_ENABLED_CAPTIONS,
};
use myna_platform::captions::Surface;
use serde::Deserialize;

use crate::processing_ui::ProcessingUi;

const DICTATION_BUS: &str = "com.canonical.Myna.Dictation";
const DICTATION_PATH: &str = "/com/canonical/Myna/Dictation";
const PROPERTY: &str = "Captions";

/// How the daemon says a captions setup is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Standing {
    Starting,
    Listening,
    Waiting,
    Failed,
    Unavailable,
    /// A status a newer daemon adds.
    #[serde(other)]
    Other,
}

/// One setup's entry in the daemon's property, without its text: the words
/// change many times a second and the screen has no use for them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Live {
    pub id: String,
    pub status: Standing,
    #[serde(default)]
    pub message: String,
    /// Why the words cannot be saved to a File output, while they cannot.
    #[serde(default)]
    pub save: String,
}

/// What the property holds; `None` when the daemon does not publish it
/// (not running, or older than captions) or it cannot be read.
pub fn parse(json: Option<&str>) -> Option<Vec<Live>> {
    #[derive(Deserialize)]
    struct Property {
        captions: Vec<Live>,
    }
    serde_json::from_str::<Property>(json?)
        .ok()
        .map(|p| p.captions)
}

/// `enabled` with `id` listed or not, every other id as it was.
pub fn toggled(enabled: &[String], id: &str, on: bool) -> Vec<String> {
    let mut list: Vec<String> = enabled.iter().filter(|e| *e != id).cloned().collect();
    if on {
        list.push(id.to_owned());
    }
    list
}

/// The setups switched on, as stored.
pub fn enabled(settings: &gio::Settings) -> Vec<String> {
    settings
        .strv(KEY_ENABLED_CAPTIONS)
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// List or unlist `id` in the store, touching nothing else.
pub fn set_enabled(settings: &gio::Settings, id: &str, on: bool) -> Result<(), glib::BoolError> {
    let now = enabled(settings);
    let next = toggled(&now, id, on);
    if next == now {
        return Ok(());
    }
    let next: Vec<&str> = next.iter().map(String::as_str).collect();
    settings.set_strv(KEY_ENABLED_CAPTIONS, next.as_slice())
}

/// Why `graph` cannot be switched on, in words.
pub fn refusal(graph: &Graph) -> Option<String> {
    match graph.source {
        Source::DefaultMic | Source::Mic { .. } => Some(gettextrs::gettext(
            "Captions do not listen to a microphone yet",
        )),
        _ => None,
    }
}

/// The line under a captions setup's name: off, or what the daemon says it
/// is doing. `live` is `None` when the daemon does not say.
pub fn status_line(graph: &Graph, on: bool, live: Option<&[Live]>) -> String {
    let gettext = gettextrs::gettext;
    let source = crate::graphs_view::source(&graph.source);
    let mut said = match (refusal(graph), on) {
        (Some(why), _) => why,
        (None, false) => gettext("Off"),
        (None, true) => match live {
            // Not running, or too old to say: claim nothing about listening.
            None => gettext("On · no word from Myna yet"),
            Some(all) => match all.iter().find(|l| l.id == graph.id) {
                None => gettext("Starting…"),
                Some(l) => match l.status {
                    Standing::Starting | Standing::Other => gettext("Starting…"),
                    Standing::Listening => {
                        // TRANSLATORS: {source} is an app or device being captioned, such as "Firefox".
                        let frame = gettext("Listening to {source}");
                        frame.replace("{source}", &source)
                    }
                    Standing::Waiting => {
                        let frame = if matches!(graph.source, Source::App { .. }) {
                            // TRANSLATORS: {source} is an app, such as "Firefox".
                            gettext("Waiting for {source} to play")
                        } else {
                            // TRANSLATORS: {source} is an audio device.
                            gettext("Waiting for {source}")
                        };
                        frame.replace("{source}", &source)
                    }
                    Standing::Failed => {
                        // TRANSLATORS: {why} is what went wrong.
                        let frame = gettext("Trying again · {why}");
                        frame.replace("{why}", &l.message)
                    }
                    Standing::Unavailable if l.message.is_empty() => gettext("Cannot run"),
                    Standing::Unavailable => l.message.clone(),
                },
            },
        },
    };
    if graph.modified() {
        said.push_str(" · ");
        said.push_str(&gettext("Modified"));
    }
    said
}

/// What opens the caption window.
pub const SHOW_COMMAND: &str = "snap run myna.captions";

/// Starts a program apart from Settings; tests use a fake.
pub trait Launch {
    fn launch(&self, command: &str) -> Result<(), String>;
}

/// Open the caption window; the error is words for a toast.
pub fn show(launcher: &dyn Launch) -> Result<(), String> {
    launcher.launch(SHOW_COMMAND).map_err(|e| {
        // TRANSLATORS: {why} is the system's reason.
        let frame = gettextrs::gettext("Could not open the captions: {why}");
        frame.replace("{why}", &e)
    })
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

/// Whether the shell draws the captions now.
pub fn shown(settings: &gio::Settings) -> bool {
    has_key(settings, KEY_CAPTIONS_SHOWN) && settings.boolean(KEY_CAPTIONS_SHOWN)
}

/// Whether the shell draws the captions on `surface`: it does, and the store
/// has the key that tells it (a store from before it has none, and setting
/// one that is not in the schema aborts).
pub fn draws_in_shell(surface: Surface, settings: &gio::Settings) -> bool {
    surface == Surface::Shell && has_key(settings, KEY_CAPTIONS_SHOWN)
}

/// Whether the store can say if finished sentences are read aloud.
pub fn can_announce(settings: &gio::Settings) -> bool {
    has_key(settings, KEY_CAPTIONS_ANNOUNCE)
}

/// What the button that shows the captions says.
pub fn button_label(shown: bool) -> String {
    if shown {
        gettextrs::gettext("Hide captions")
    } else {
        gettextrs::gettext("Show Captions")
    }
}

/// The button: flip the overlay where the shell draws it, else open the
/// caption window.
pub fn press(
    surface: Surface,
    settings: &gio::Settings,
    launcher: &dyn Launch,
) -> Result<(), String> {
    if draws_in_shell(surface, settings) {
        return settings
            .set_boolean(KEY_CAPTIONS_SHOWN, !shown(settings))
            .map_err(|e| {
                // TRANSLATORS: {why} is the system's reason.
                gettextrs::gettext("Could not open the captions: {why}")
                    .replace("{why}", &e.to_string())
            });
    }
    show(launcher)
}

/// The real launcher: detached through GIO, so the window outlives
/// Settings and is not its child.
pub struct GioLauncher;

impl Launch for GioLauncher {
    fn launch(&self, command: &str) -> Result<(), String> {
        let app = gio::AppInfo::create_from_commandline(
            command,
            Some("Myna Captions"),
            gio::AppInfoCreateFlags::NONE,
        )
        .map_err(|e| e.to_string())?;
        app.launch(&[], None::<&gio::AppLaunchContext>)
            .map_err(|e| e.to_string())
    }
}

/// The switch on a captions setup `graph`, `name` as shown. Insensitive,
/// off, with the reason as its tooltip when the setup cannot run.
pub fn switch(ui: &Rc<ProcessingUi>, graph: &Graph, name: &str) -> gtk::Switch {
    let refused = refusal(graph);
    let on = refused.is_none() && enabled(&ui.settings).contains(&graph.id);
    let switch = gtk::Switch::builder()
        .active(on)
        .valign(gtk::Align::Center)
        .sensitive(refused.is_none())
        .build();
    // TRANSLATORS: the switch on a graph's card; {name} is the graph.
    let frame = gettextrs::gettext("Use {name}");
    switch.update_property(&[gtk::accessible::Property::Label(
        &frame.replace("{name}", name),
    )]);
    if let Some(why) = &refused {
        switch.set_tooltip_text(Some(why));
        switch.update_property(&[gtk::accessible::Property::Description(why)]);
    }
    switch.connect_state_set({
        let (ui, id) = (Rc::downgrade(ui), graph.id.clone());
        move |_, state| {
            if let Some(ui) = ui.upgrade() {
                if let Err(e) = set_enabled(&ui.settings, &id, state) {
                    glib::g_warning!(crate::LOG_DOMAIN, "captions not switched: {e}");
                    ui.overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                        "Could not save the change",
                    )));
                }
            }
            glib::Propagation::Proceed
        }
    });
    switch
}

/// Calls `changed` with what the daemon says now, then again whenever that
/// changes or the daemon comes or goes, for as long as the application runs.
pub fn follow(changed: impl Fn(Option<Vec<Live>>) + 'static) {
    glib::MainContext::default().spawn_local(async move {
        let connection = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => connection,
            Err(e) => return glib::g_warning!(crate::LOG_DOMAIN, "{PROPERTY} not followed: {e}"),
        };
        let proxy = gio::DBusProxy::new_future(
            &connection,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            Some(DICTATION_BUS),
            DICTATION_PATH,
            DICTATION_BUS,
        )
        .await;
        let proxy = match proxy {
            Ok(proxy) => proxy,
            Err(e) => return glib::g_warning!(crate::LOG_DOMAIN, "{PROPERTY} not followed: {e}"),
        };
        let read = |proxy: &gio::DBusProxy| {
            let value = proxy.cached_property(PROPERTY);
            parse(value.as_ref().and_then(|v| v.str()))
        };
        let changed = Rc::new(changed);
        changed(read(&proxy));
        proxy.connect_local("g-properties-changed", false, {
            let changed = changed.clone();
            move |values| {
                changed(read(&values[0].get().ok()?));
                None
            }
        });
        proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| changed(read(proxy)));
        // The proxy lives as long as this task.
        std::future::pending::<()>().await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn caption(source: Source) -> Graph {
        let mut graph = Graph::new("cap", "Caption Firefox", vec![]);
        graph.kind = myna_core::graphs::Kind::Captions;
        graph.source = source;
        graph
    }

    fn firefox() -> Graph {
        caption(Source::App {
            name: "Firefox".into(),
        })
    }

    fn live(status: Standing, message: &str) -> Vec<Live> {
        vec![Live {
            id: "cap".into(),
            status,
            message: message.into(),
            save: String::new(),
        }]
    }

    #[test]
    fn the_property_reads_as_each_setups_standing_or_nothing() {
        let json = r#"{"captions":[{"id":"a","name":"A","status":"waiting","message":"Gone","text":"Hi","stable":2},{"id":"b","name":"B","status":"listening","text":"","stable":0},{"id":"c","name":"C","status":"newfangled","text":"","stable":0}]}"#;
        let all = parse(Some(json)).unwrap();
        assert_eq!(all[0].status, Standing::Waiting);
        assert_eq!(all[0].message, "Gone");
        assert_eq!(all[1].status, Standing::Listening);
        assert_eq!(all[2].status, Standing::Other);
        assert_eq!(parse(Some(r#"{"captions":[]}"#)), Some(vec![]));
        assert_eq!(parse(Some("[")), None);
        assert_eq!(parse(None), None);
    }

    #[test]
    fn toggling_lists_or_unlists_only_that_id() {
        let two = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(toggled(&two, "c", true), ["a", "b", "c"]);
        assert_eq!(toggled(&two, "a", true), ["b", "a"]);
        assert_eq!(toggled(&two, "a", false), ["b"]);
        assert_eq!(toggled(&two, "z", false), ["a", "b"]);
    }

    #[test]
    fn a_microphone_setup_is_refused_with_the_reason() {
        for source in [Source::DefaultMic, Source::Mic { node: "n".into() }] {
            assert_eq!(
                refusal(&caption(source)).as_deref(),
                Some("Captions do not listen to a microphone yet")
            );
        }
        assert_eq!(refusal(&firefox()), None);
        assert_eq!(refusal(&caption(Source::Output { sink: "S".into() })), None);
    }

    #[test]
    fn the_status_line_says_what_the_daemon_says() {
        let line = |on, live: Option<&[Live]>| status_line(&firefox(), on, live);
        assert_eq!(line(false, None), "Off");
        // A stale answer never makes a switched-off setup look on.
        let stale = live(Standing::Listening, "");
        assert_eq!(line(false, Some(&stale)), "Off");
        assert_eq!(
            line(true, Some(&live(Standing::Listening, ""))),
            "Listening to Firefox"
        );
        assert_eq!(
            line(
                true,
                Some(&live(Standing::Waiting, "Firefox is not playing"))
            ),
            "Waiting for Firefox to play"
        );
        assert_eq!(line(true, Some(&live(Standing::Starting, ""))), "Starting…");
        assert_eq!(line(true, Some(&[])), "Starting…");
        assert_eq!(
            line(true, Some(&live(Standing::Unavailable, "Needs a model"))),
            "Needs a model"
        );
        assert_eq!(
            line(true, Some(&live(Standing::Failed, "No backend"))),
            "Trying again · No backend"
        );
    }

    #[test]
    fn the_status_line_does_not_mislead_when_the_daemon_is_silent() {
        let said = status_line(&firefox(), true, None);
        assert!(said.starts_with("On"), "{said}");
        assert!(!said.contains("Listening"), "{said}");
    }

    #[test]
    fn a_microphone_setup_reads_its_reason_not_off() {
        let mic = caption(Source::DefaultMic);
        assert_eq!(
            status_line(&mic, false, None),
            "Captions do not listen to a microphone yet"
        );
    }

    #[test]
    fn an_output_setup_waits_for_its_device_not_for_it_to_play() {
        let graph = caption(Source::Output {
            sink: "Speakers".into(),
        });
        assert_eq!(
            status_line(&graph, true, Some(&live(Standing::Waiting, ""))),
            "Waiting for Speakers"
        );
    }

    fn store() -> gio::Settings {
        crate::processing_ui::tests::store(&myna_core::graphs::Graphs::shipped())
    }

    #[test]
    fn on_a_shell_that_draws_captions_the_button_flips_the_overlay_and_launches_nothing() {
        let (settings, launcher) = (store(), Fake(RefCell::default(), Ok(())));
        assert!(!shown(&settings));
        assert_eq!(press(Surface::Shell, &settings, &launcher), Ok(()));
        assert!(shown(&settings));
        assert_eq!(press(Surface::Shell, &settings, &launcher), Ok(()));
        assert!(!shown(&settings));
        assert!(launcher.0.borrow().is_empty());
    }

    #[test]
    fn elsewhere_the_button_opens_the_window_and_leaves_the_overlay_alone() {
        let (settings, launcher) = (store(), Fake(RefCell::default(), Ok(())));
        assert_eq!(press(Surface::Window, &settings, &launcher), Ok(()));
        assert_eq!(*launcher.0.borrow(), ["snap run myna.captions"]);
        assert!(!shown(&settings));
    }

    /// A store from before the key: writing it would abort the process.
    #[test]
    fn a_store_without_the_overlay_key_falls_back_to_the_window() {
        let dir = std::env::temp_dir().join(format!("myna-old-schema-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("old.gschema.xml"),
            r#"<schemalist><schema id="old.Myna" path="/old/"><key name="sounds" type="b">
            <default>true</default></key></schema></schemalist>"#,
        )
        .unwrap();
        assert!(std::process::Command::new("glib-compile-schemas")
            .arg(&dir)
            .status()
            .unwrap()
            .success());
        let schema = gio::SettingsSchemaSource::from_directory(&dir, None, false)
            .unwrap()
            .lookup("old.Myna", true)
            .unwrap();
        let settings = gio::Settings::new_full(
            &schema,
            Some(&gio::functions::memory_settings_backend_new()),
            None,
        );
        let launcher = Fake(RefCell::default(), Ok(()));
        assert!(!draws_in_shell(Surface::Shell, &settings));
        assert_eq!(press(Surface::Shell, &settings, &launcher), Ok(()));
        assert_eq!(launcher.0.borrow().len(), 1);
        assert!(!shown(&settings));
    }

    #[test]
    fn the_button_says_what_it_will_do() {
        assert_eq!(button_label(false), "Show Captions");
        assert_eq!(button_label(true), "Hide captions");
    }

    struct Fake(RefCell<Vec<String>>, Result<(), String>);

    impl Launch for Fake {
        fn launch(&self, command: &str) -> Result<(), String> {
            self.0.borrow_mut().push(command.to_owned());
            self.1.clone()
        }
    }

    #[test]
    fn show_runs_the_snaps_captions_app_and_reports_a_failure() {
        let ok = Fake(RefCell::default(), Ok(()));
        assert_eq!(show(&ok), Ok(()));
        assert_eq!(*ok.0.borrow(), ["snap run myna.captions"]);
        let bad = Fake(RefCell::default(), Err("no snap".into()));
        let said = show(&bad).unwrap_err();
        assert!(said.contains("no snap"), "{said}");
    }
}
