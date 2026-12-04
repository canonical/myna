//! What a setup's audio can come from, as the source chip's menu lists it.
//!
//! Settings is unconfined, so it asks PipeWire itself (through
//! [`SourceCatalog`]) rather than the daemon. Nothing here touches GTK: the
//! menu is built from [`sections`], and tests use a fake catalog.

use myna_audio::{AudioNode, AudioNodes, NodeKind};
use myna_core::graphs::{Kind, Source};

/// Where the audio nodes come from: the real graph, or a fake in tests.
pub trait SourceCatalog {
    /// The nodes now, or `None` when the audio system cannot be asked, in
    /// which case nothing is claimed gone.
    fn nodes(&self) -> Option<Vec<AudioNode>>;
}

/// The live PipeWire registry.
pub struct PipeWireCatalog(AudioNodes);

impl PipeWireCatalog {
    pub fn connect() -> Option<Self> {
        AudioNodes::new().ok().map(Self)
    }
}

impl SourceCatalog for PipeWireCatalog {
    fn nodes(&self) -> Option<Vec<AudioNode>> {
        Some(self.0.list())
    }
}

/// Nodes a rig describes in `MYNA_CONFIG_FAKE_AUDIO_NODES` as JSON
/// `[[kind, name, title, media, running], ...]` with kind `app`, `mic` or
/// `sink`; debug builds only, so a screenshot rig needs no sound server.
#[cfg(debug_assertions)]
pub fn rig_catalog() -> Option<Box<dyn SourceCatalog>> {
    struct Fixed(Vec<AudioNode>);
    impl SourceCatalog for Fixed {
        fn nodes(&self) -> Option<Vec<AudioNode>> {
            Some(self.0.clone())
        }
    }
    let text = std::env::var("MYNA_CONFIG_FAKE_AUDIO_NODES").ok()?;
    let rows: Vec<(String, String, String, String, bool)> = serde_json::from_str(&text).ok()?;
    let nodes = rows
        .into_iter()
        .zip(1u64..)
        .map(|((kind, name, title, media, running), serial)| AudioNode {
            serial,
            kind: match kind.as_str() {
                "app" => NodeKind::App,
                "sink" => NodeKind::Sink,
                _ => NodeKind::Mic,
            },
            name,
            title,
            media,
            running,
        })
        .collect();
    Some(Box::new(Fixed(nodes)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Microphones,
    Applications,
    Outputs,
}

impl Group {
    pub fn title(self) -> String {
        match self {
            Group::Microphones => gettextrs::gettext("Microphones"),
            Group::Applications => gettextrs::gettext("Applications"),
            Group::Outputs => gettextrs::gettext("Outputs"),
        }
    }

    fn of(source: &Source) -> Option<Self> {
        match source {
            Source::DefaultMic | Source::Mic { .. } => Some(Group::Microphones),
            Source::App { .. } => Some(Group::Applications),
            Source::Output { .. } => Some(Group::Outputs),
            Source::File => None,
        }
    }
}

/// One line of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub source: Source,
    /// The words for it, never a node name that a person has to decode.
    pub label: String,
    /// A dim line under it: the tab or track playing, or "Not connected".
    pub note: String,
    /// False when the graph holds no such source now.
    pub present: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub group: Group,
    pub entries: Vec<Entry>,
}

/// The menu for a setup of `kind` that now stores `stored`. Dictation lists
/// microphones; captions list applications and outputs, since they refuse a
/// microphone; a file setup has no source. The stored source is always
/// there, flagged when gone, and a stored microphone of captions says why it
/// does nothing.
pub fn sections(kind: Kind, nodes: Option<&[AudioNode]>, stored: &Source) -> Vec<Section> {
    if kind == Kind::File {
        return Vec::new();
    }
    let mut out: Vec<Section> = Vec::new();
    fn add(out: &mut Vec<Section>, group: Group, entry: Entry) {
        match out.iter_mut().find(|s| s.group == group) {
            Some(section) => section.entries.push(entry),
            None => out.push(Section {
                group,
                entries: vec![entry],
            }),
        }
    }
    if kind != Kind::Captions {
        add(
            &mut out,
            Group::Microphones,
            Entry {
                source: Source::DefaultMic,
                label: gettextrs::gettext("Default microphone"),
                note: String::new(),
                present: true,
            },
        );
    }
    for choice in myna_audio::group(nodes.unwrap_or_default()) {
        let group = match choice.kind {
            NodeKind::Mic if kind == Kind::Captions => continue,
            NodeKind::Mic => Group::Microphones,
            NodeKind::App if kind == Kind::Captions => Group::Applications,
            NodeKind::Sink if kind == Kind::Captions => Group::Outputs,
            _ => continue,
        };
        add(
            &mut out,
            group,
            Entry {
                source: choice.source,
                label: choice.label,
                note: choice.subtitle,
                present: true,
            },
        );
    }
    if let Some(group) = Group::of(stored) {
        let listed = out
            .iter()
            .any(|s| s.entries.iter().any(|e| &e.source == stored));
        if !listed {
            let (label, present) = describe(nodes, stored);
            let note = if refused(kind, stored) {
                refusal()
            } else if present {
                String::new()
            } else {
                not_connected()
            };
            add(
                &mut out,
                group,
                Entry {
                    source: stored.clone(),
                    label,
                    note,
                    present,
                },
            );
        }
    }
    let rank = |g: Group| match g {
        Group::Microphones => 0,
        Group::Applications => 1,
        Group::Outputs => 2,
    };
    out.sort_by_key(|s| rank(s.group));
    out
}

/// Whether `stored` is an input that `kind` is stored with but cannot run:
/// captions do not listen to a microphone yet.
pub fn refused(kind: Kind, stored: &Source) -> bool {
    kind == Kind::Captions && matches!(stored, Source::DefaultMic | Source::Mic { .. })
}

/// What a person is told about such an input, and what to do.
pub fn refusal() -> String {
    gettextrs::gettext(
        "Captions cannot listen to a microphone yet, so pick an application or an output",
    )
}

pub fn not_connected() -> String {
    gettextrs::gettext("Not connected")
}

/// How a screen reader names a source: gone ones say so.
pub fn spoken(label: &str, present: bool) -> String {
    if present {
        return label.to_owned();
    }
    // TRANSLATORS: a source that is stored but not there now; {source} is its name.
    gettextrs::gettext("Not connected ({source})").replace("{source}", label)
}

/// What the chip says of `stored`: its label, and whether it is present.
/// With no node list to check against, a source is taken to be present.
pub fn describe(nodes: Option<&[AudioNode]>, stored: &Source) -> (String, bool) {
    let present = match (nodes, stored) {
        (_, Source::DefaultMic | Source::File) | (None, _) => true,
        (Some(nodes), _) => !matches!(
            myna_audio::resolve(nodes, stored),
            myna_audio::Resolved::Gone
        ),
    };
    let listed = nodes.and_then(|nodes| {
        myna_audio::group(nodes)
            .into_iter()
            .find(|c| &c.source == stored)
            .map(|c| c.label)
    });
    let label = match (stored, listed) {
        (Source::DefaultMic, _) => gettextrs::gettext("Default microphone"),
        (_, Some(label)) => label,
        (Source::Mic { node }, None) => tidy(node),
        (Source::Output { sink }, None) => tidy(sink),
        (Source::App { name }, None) => name.clone(),
        (Source::File, None) => String::new(),
    };
    (label, present)
}

/// A node name a person can read: `alsa_input.usb-Blue_Yeti-00.analog` is
/// "Blue Yeti-00". All a stored microphone or output leaves once it is gone.
fn tidy(node: &str) -> String {
    let device = node.split_once('.').map_or(node, |(_, rest)| rest);
    let device = device.split('.').next().unwrap_or(device);
    let device = ["usb-", "pci-", "platform-"]
        .iter()
        .find_map(|bus| device.strip_prefix(bus))
        .unwrap_or(device);
    device.replace('_', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(serial: u64, kind: NodeKind, name: &str, title: &str, media: &str) -> AudioNode {
        AudioNode {
            serial,
            kind,
            name: name.into(),
            title: title.into(),
            media: media.into(),
            running: false,
        }
    }

    fn graph() -> Vec<AudioNode> {
        vec![
            node(10, NodeKind::Sink, "alsa_output.pci.analog", "Speakers", ""),
            node(11, NodeKind::App, "", "Firefox", "Meet"),
            node(15, NodeKind::App, "", "Firefox", "Old tab"),
            node(12, NodeKind::Mic, "alsa_input.usb-headset", "Headset", ""),
        ]
    }

    fn titles(sections: &[Section]) -> Vec<(Group, Vec<String>)> {
        sections
            .iter()
            .map(|s| (s.group, s.entries.iter().map(|e| e.label.clone()).collect()))
            .collect()
    }

    #[test]
    fn dictation_lists_the_default_mic_and_microphones_only() {
        let got = sections(Kind::Dictation, Some(&graph()), &Source::DefaultMic);
        assert_eq!(
            titles(&got),
            [(
                Group::Microphones,
                vec!["Default microphone".to_owned(), "Headset".to_owned()]
            )]
        );
    }

    #[test]
    fn captions_list_applications_and_outputs_but_no_microphone() {
        let got = sections(
            Kind::Captions,
            Some(&graph()),
            &Source::App {
                name: "Firefox".into(),
            },
        );
        assert_eq!(
            titles(&got),
            [
                (Group::Applications, vec!["Firefox".to_owned()]),
                (Group::Outputs, vec!["Speakers output".to_owned()]),
            ]
        );
        let app = &got[0].entries[0];
        assert_eq!(
            app.source,
            Source::App {
                name: "Firefox".into()
            }
        );
        assert!(app.present);
    }

    #[test]
    fn a_stored_microphone_of_captions_stays_and_says_it_does_nothing() {
        for stored in [
            Source::DefaultMic,
            Source::Mic {
                node: "alsa_input.usb-headset".into(),
            },
        ] {
            assert!(refused(Kind::Captions, &stored));
            assert!(!refused(Kind::Dictation, &stored));
            let got = sections(Kind::Captions, Some(&graph()), &stored);
            let mics = got.iter().find(|s| s.group == Group::Microphones).unwrap();
            assert_eq!(mics.entries.len(), 1, "only the stored one");
            assert_eq!(mics.entries[0].source, stored);
            assert_eq!(mics.entries[0].note, refusal());
        }
        assert!(!refused(Kind::Captions, &Source::App { name: "x".into() }));
    }

    #[test]
    fn a_file_setup_has_no_sources() {
        assert!(sections(Kind::File, Some(&graph()), &Source::File).is_empty());
    }

    #[test]
    fn a_gone_source_stays_in_its_group_flagged_not_connected() {
        let gone = Source::App {
            name: "Zoom".into(),
        };
        let got = sections(Kind::Captions, Some(&graph()), &gone);
        let apps = got.iter().find(|s| s.group == Group::Applications).unwrap();
        let zoom = apps
            .entries
            .iter()
            .find(|e| e.source == gone)
            .expect("kept");
        assert!(!zoom.present);
        assert_eq!(zoom.label, "Zoom");
        assert_eq!(zoom.note, "Not connected");
        assert!(
            apps.entries.iter().any(|e| e.present),
            "others still listed"
        );
        assert_eq!(describe(Some(&graph()), &gone), ("Zoom".to_owned(), false));
    }

    #[test]
    fn a_gone_source_is_spoken_as_not_connected() {
        assert_eq!(spoken("Zoom", false), "Not connected (Zoom)");
        assert_eq!(spoken("Zoom", true), "Zoom");
    }

    #[test]
    fn a_gone_microphone_reads_as_words_not_a_node_name() {
        let gone = Source::Mic {
            node: "alsa_input.usb-Blue_Yeti_123-00.analog_stereo".into(),
        };
        let (label, present) = describe(Some(&graph()), &gone);
        assert!(!present);
        assert!(
            !label.contains("alsa_input") && !label.contains('_'),
            "{label}"
        );
        assert!(label.contains("Blue Yeti"), "{label}");
    }

    #[test]
    fn a_present_source_is_labelled_by_its_title() {
        let mic = Source::Mic {
            node: "alsa_input.usb-headset".into(),
        };
        assert_eq!(describe(Some(&graph()), &mic), ("Headset".to_owned(), true));
        let out = Source::Output {
            sink: "alsa_output.pci.analog".into(),
        };
        assert_eq!(
            describe(Some(&graph()), &out),
            ("Speakers output".to_owned(), true)
        );
        assert_eq!(
            describe(Some(&graph()), &Source::DefaultMic),
            ("Default microphone".to_owned(), true)
        );
    }

    #[test]
    fn an_unreachable_audio_system_claims_nothing_gone() {
        let app = Source::App {
            name: "Firefox".into(),
        };
        assert_eq!(describe(None, &app), ("Firefox".to_owned(), true));
        let got = sections(Kind::Captions, None, &app);
        assert!(got.iter().flat_map(|s| &s.entries).all(|e| e.present));
        assert!(got.iter().flat_map(|s| &s.entries).any(|e| e.source == app));
    }

    #[test]
    fn dictation_keeps_a_stored_application_it_cannot_list() {
        let app = Source::App {
            name: "Firefox".into(),
        };
        let got = sections(Kind::Dictation, Some(&[]), &app);
        assert!(got
            .iter()
            .flat_map(|s| &s.entries)
            .any(|e| e.source == app && !e.present));
    }
}
