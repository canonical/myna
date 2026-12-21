use super::*;
use crate::processing_ui::tests::{all, installed};
use myna_graphs::graphs::Graphs;

fn shown(ui: &Rc<ProcessingUi>) -> (adw::PreferencesGroup, gtk::Switch, adw::ActionRow) {
    let group = group(ui).expect("the schema has the keys");
    let mut widgets = Vec::new();
    all(group.upcast_ref(), &mut widgets);
    let switch = widgets
        .iter()
        .find_map(|w| w.downcast_ref::<gtk::Switch>().cloned())
        .expect("the switch");
    let folder = widgets
        .iter()
        .filter_map(|w| w.downcast_ref::<adw::ActionRow>().cloned())
        .find(|r| r.title() == "Audio Folder…")
        .expect("the folder row");
    (group, switch, folder)
}

fn choose(ui: &ProcessingUi, folder: &Path) {
    let pair = (
        folder.to_string_lossy().into_owned(),
        "/run/doc/1/a".to_owned(),
    );
    ui.settings
        .set_value(KEY_FOLDER, &pair.to_variant())
        .unwrap();
}

#[test]
fn audio_is_saved_only_once_switched_on_with_a_folder() {
    crate::ui::on_gtk_thread(|| {
        let (ui, _page) = installed(&Graphs::shipped());
        let (_group, switch, folder) = shown(&ui);
        assert!(!switch.is_active(), "off as shipped");
        assert_eq!(folder.subtitle().unwrap(), "Not chosen yet");

        let here = std::env::temp_dir();
        choose(&ui, &here);
        assert_eq!(folder.subtitle().unwrap(), here.display().to_string());
        assert!(
            !ui.settings.boolean(KEY_SAVE),
            "a folder alone saves nothing"
        );
        switch.set_active(true);
        assert!(ui.settings.boolean(KEY_SAVE));
        switch.set_active(false);
        assert!(!ui.settings.boolean(KEY_SAVE));

        choose(&ui, Path::new("/nonexistent/myna"));
        assert_eq!(
            folder.subtitle().unwrap(),
            "/nonexistent/myna is gone. Choose another"
        );
    });
}

const PORTAL: &str = "org.freedesktop.portal.Documents";
const PORTAL_XML: &str = r#"<node><interface name="org.freedesktop.portal.Documents">
        <method name="AddFull">
            <arg type="ah" direction="in"/><arg type="u" direction="in"/>
            <arg type="s" direction="in"/><arg type="as" direction="in"/>
            <arg type="as" direction="out"/><arg type="a{sv}" direction="out"/>
        </method>
    </interface></node>"#;

fn until(what: &str, done: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < end, "never happened: {what}");
        if !context.iteration(false) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// From the folder the chooser returns, with the document portal stood in
/// for.
#[test]
fn a_picked_folder_is_shared_and_stored_and_a_refused_one_says_why() {
    crate::ui::on_gtk_thread(|| {
        let root = std::env::temp_dir().join(format!("myna-audio-ui-{}", std::process::id()));
        let picked = root.join("Audio");
        let shared = root.join("doc/ab/Audio");
        for dir in [&picked, &shared] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
        let refuse = Rc::new(Cell::new(false));
        let node = gio::DBusNodeInfo::for_xml(PORTAL_XML).unwrap();
        let served = bus
            .register_object(
                "/org/freedesktop/portal/documents",
                &node.lookup_interface(PORTAL).unwrap(),
            )
            .method_call({
                let (refuse, mount) = (Rc::clone(&refuse), root.join("doc"));
                move |_, _, _, _, _, _, call| {
                    if refuse.get() {
                        call.return_dbus_error("org.example.Denied", "not this one");
                        return;
                    }
                    let mut mount = mount.to_str().unwrap().as_bytes().to_vec();
                    mount.push(0);
                    let extra = glib::VariantDict::new(None);
                    extra.insert_value("mountpoint", &mount.to_variant());
                    call.return_value(Some(&glib::Variant::tuple_from_iter([
                        vec!["ab"].to_variant(),
                        extra.end(),
                    ])));
                }
            })
            .build()
            .unwrap();
        let owned = Rc::new(Cell::new(false));
        let name = gio::bus_own_name_on_connection(
            &bus,
            PORTAL,
            // A test before this one may have had the real one started.
            gio::BusNameOwnerFlags::REPLACE,
            {
                let owned = Rc::clone(&owned);
                move |_, _| owned.set(true)
            },
            |_, _| {},
        );
        until("the portal is up", || owned.get());

        let (ui, _page) = installed(&Graphs::shipped());
        let (group, this) = built(&ui).unwrap();
        let stored = || {
            let value = ui.settings.value(KEY_FOLDER);
            value.get::<(String, String)>().unwrap()
        };
        let pick = |folder: &Path, then_on| {
            let this = Rc::downgrade(&this);
            let context = glib::MainContext::default();
            context.block_on(SaveAudio::picked(this, folder.to_owned(), then_on));
        };
        pick(&picked, false);
        assert!(
            !ui.settings.boolean(KEY_SAVE),
            "only a folder was asked for"
        );
        pick(&picked, true);
        assert!(ui.settings.boolean(KEY_SAVE));
        assert!(this.switch.is_active());
        let pair = (
            picked.to_str().unwrap().to_owned(),
            shared.to_str().unwrap().to_owned(),
        );
        assert_eq!(stored(), pair);
        assert_eq!(this.folder.subtitle().unwrap(), pair.0);

        refuse.set(true);
        pick(&root, true);
        let said = || {
            let mut widgets = Vec::new();
            all(ui.overlay.upcast_ref(), &mut widgets);
            widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .map(|l| l.text().to_string())
                .find(|text| text.starts_with("Myna cannot save to "))
        };
        until("the refusal is told", || said().is_some());
        let said = said().unwrap();
        let name_of = root.file_name().unwrap().to_str().unwrap();
        assert!(
            said.contains(name_of) && said.contains("not this one"),
            "{said}"
        );
        assert_eq!(stored(), pair, "the folder that works is kept");
        drop(group);

        gio::bus_unown_name(name);
        bus.unregister_object(served).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    });
}
