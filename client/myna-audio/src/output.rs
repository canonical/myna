//! Whether what the daemon plays can reach the microphone.
//!
//! The start cue is kept out of the model by silencing the microphone while
//! it sounds, which also silences a person who speaks at once. On headphones
//! or a headset the cue never reaches the microphone, so there is nothing to
//! silence. [`cue_stays_out_of_mic`] answers from the default output the
//! graph has now, and says `false` whenever it is not sure.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use pipewire::{
    context::ContextRc,
    main_loop::MainLoopRc,
    metadata::{Metadata, MetadataListener},
    types::ObjectType,
};

/// `device.form-factor` values that sit in or on the ear.
const EAR_FORM_FACTORS: [&str; 4] = ["headphone", "headset", "hands-free", "hearing-aid"];

/// Icons a device carries when it is headphones or a headset.
const EAR_ICONS: [&str; 2] = ["audio-headphones", "audio-headset"];

/// Whether an output node with these properties is worn in the ear.
#[must_use]
pub fn is_worn(prop: impl Fn(&str) -> Option<String>) -> bool {
    if prop("device.form-factor").is_some_and(|f| EAR_FORM_FACTORS.contains(&f.as_str())) {
        return true;
    }
    ["device.icon_name", "device.icon-name"]
        .iter()
        .filter_map(|key| prop(key))
        .any(|icon| EAR_ICONS.contains(&icon.as_str()))
}

/// The sink name in a `default.audio.sink` metadata value, `{"name":"x"}`.
fn sink_name(value: &str) -> Option<String> {
    let after = value.split("\"name\"").nth(1)?;
    after.split('"').nth(1).map(str::to_owned)
}

/// Whether the default output is worn in the ear, so the start cue cannot
/// reach the microphone. `false` when unsure: `PipeWire` does not answer, there
/// is no default output, or nothing says it is headphones.
#[must_use]
pub fn cue_stays_out_of_mic() -> bool {
    probe().unwrap_or(false)
}

fn probe() -> Option<bool> {
    let main_loop = MainLoopRc::new(None).ok()?;
    let context = ContextRc::new(&main_loop, None).ok()?;
    let core = context.connect_rc(None).ok()?;
    let registry = core.get_registry_rc().ok()?;
    let sinks: Rc<RefCell<HashMap<String, HashMap<String, String>>>> = Rc::default();
    let devices: Rc<RefCell<HashMap<u32, HashMap<String, String>>>> = Rc::default();
    let default: Rc<RefCell<Option<String>>> = Rc::default();
    let bound: Rc<RefCell<Vec<(Metadata, MetadataListener)>>> = Rc::default();
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let sinks = Rc::clone(&sinks);
            let devices = Rc::clone(&devices);
            let default = Rc::clone(&default);
            let bound = Rc::clone(&bound);
            let registry = registry.clone();
            move |global| {
                let Some(props) = &global.props else { return };
                let node = matches!(global.type_, ObjectType::Node);
                let metadata = matches!(global.type_, ObjectType::Metadata);
                let device = matches!(global.type_, ObjectType::Device);
                if device {
                    let all = props
                        .iter()
                        .map(|(k, v)| (k.to_owned(), v.to_owned()))
                        .collect();
                    devices.borrow_mut().insert(global.id, all);
                    return;
                }
                if node && props.get("media.class").is_some_and(|c| c == "Audio/Sink") {
                    let Some(name) = props.get("node.name") else {
                        return;
                    };
                    let all = props
                        .iter()
                        .map(|(k, v)| (k.to_owned(), v.to_owned()))
                        .collect();
                    sinks.borrow_mut().insert(name.to_owned(), all);
                } else if metadata && props.get("metadata.name") == Some("default") {
                    let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
                        return;
                    };
                    let default = Rc::clone(&default);
                    let listener = metadata
                        .add_listener_local()
                        .property(move |_, key, _, value| {
                            if key == Some("default.audio.sink") {
                                *default.borrow_mut() = value.and_then(sink_name);
                            }
                            0
                        })
                        .register();
                    bound.borrow_mut().push((metadata, listener));
                }
            }
        })
        .register();
    // The globals first; the metadata's properties arrive after it is bound.
    for _ in 0..2 {
        let seq = core.sync(0).ok()?;
        let _done = core
            .add_listener_local()
            .done({
                let main_loop = main_loop.clone();
                move |_, done| {
                    if done == seq {
                        main_loop.quit();
                    }
                }
            })
            .register();
        main_loop.run();
    }
    let name = default.borrow().clone();
    let sinks = sinks.borrow();
    let devices = devices.borrow();
    myna_core::dbg_log!(
        "audio",
        "default output {name:?} among {} sinks, {} devices",
        sinks.len(),
        devices.len()
    );
    let node = sinks.get(&name?)?;
    let mut keys: Vec<_> = node.keys().map(String::as_str).collect();
    keys.sort_unstable();
    myna_core::dbg_log!("audio", "default output properties: {keys:?}");
    let device = node
        .get("device.id")
        .and_then(|id| id.parse::<u32>().ok())
        .and_then(|id| devices.get(&id));
    Some(is_worn(|key| {
        node.get(key)
            .or_else(|| device.and_then(|d| d.get(key)))
            .cloned()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worn(pairs: &[(&str, &str)]) -> bool {
        is_worn(|key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn headphones_and_headsets_are_worn_by_form_factor_or_icon() {
        assert!(worn(&[("device.form-factor", "headset")]));
        assert!(worn(&[("device.form-factor", "headphone")]));
        assert!(worn(&[("device.icon_name", "audio-headphones")]));
        assert!(worn(&[("device.icon-name", "audio-headset")]));
    }

    #[test]
    fn speakers_displays_and_unknowns_are_not() {
        assert!(!worn(&[("device.form-factor", "speaker")]));
        assert!(!worn(&[("device.form-factor", "portable")]));
        assert!(!worn(&[("device.icon_name", "video-display")]));
        assert!(!worn(&[("device.icon-name", "audio-card-analog")]));
        assert!(!worn(&[]));
    }

    #[test]
    fn the_default_sink_is_named_in_the_metadata_value() {
        assert_eq!(
            sink_name(r#"{"name":"alsa_output.pci-0000_c1_00.6.HiFi__Headphones__sink"}"#)
                .as_deref(),
            Some("alsa_output.pci-0000_c1_00.6.HiFi__Headphones__sink")
        );
        assert_eq!(sink_name("{}"), None);
    }

    /// Properties of the sink nodes `pw-dump` shows on real machines.
    #[test]
    fn a_sandboxed_client_that_sees_only_names_is_never_sure() {
        assert!(!worn(&[
            (
                "node.name",
                "alsa_output.pci-0000_c1_00.6.HiFi__Headphones__sink"
            ),
            ("media.class", "Audio/Sink"),
            ("object.serial", "85"),
        ]));
    }

    #[test]
    fn real_sinks_from_pw_dump() {
        let headphones = [
            ("device.api", "alsa"),
            ("device.icon-name", "audio-card-analog"),
            ("device.icon_name", "audio-headphones"),
            ("device.profile.name", "HiFi: Headphones: sink"),
            ("media.class", "Audio/Sink"),
        ];
        let hdmi = [
            ("device.api", "alsa"),
            ("device.icon-name", "audio-card-analog"),
            ("device.icon_name", "video-display"),
            ("device.profile.name", "HiFi: HDMI3: sink"),
        ];
        let chug_hdmi = [
            ("device.api", "alsa"),
            ("device.profile.name", "hdmi-stereo"),
            ("media.class", "Audio/Sink"),
        ];
        assert!(worn(&headphones));
        assert!(!worn(&hdmi));
        assert!(!worn(&chug_hdmi));
    }

    /// `pw-dump` of the laptop's sinks and sound devices, headphones plugged in.
    #[test]
    fn the_laptops_headphones_are_worn_and_its_hdmi_is_not() {
        let dump: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/data/pw-dump-laptop-sinks.json")).unwrap();
        let text = |o: &serde_json::Value, key: &str| o["props"][key].as_str().map(str::to_owned);
        let mut verdicts = Vec::new();
        for node in dump.iter().filter(|o| o["type"] == "Node") {
            let device = dump
                .iter()
                .find(|o| o["type"] == "Device" && o["id"] == node["props"]["device.id"]);
            let verdict =
                is_worn(|key| text(node, key).or_else(|| device.and_then(|d| text(d, key))));
            verdicts.push((text(node, "node.name").unwrap(), verdict));
        }
        assert_eq!(verdicts.len(), 5);
        for (name, worn) in verdicts {
            assert_eq!(worn, name.contains("Headphones"), "{name}");
        }
    }
}
