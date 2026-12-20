//! Speaker diarization wire contract (`myna-diarization-v1`), turn merging,
//! word-to-speaker alignment, transcript formatting, and session-only speaker
//! renaming.
//!
//! Pure, dependency-light logic shared by the daemon (`myna-desktop`),
//! Settings (`myna-config`), and live caption overlays (`myna-captions` /
//! `myna-shell`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::events::Segment;

/// Wire protocol identifier advertised by diarization providers.
pub const DIARIZATION_PROTOCOL: &str = "myna-diarization-v1";

/// The speaker identification providers Myna knows by name.
pub const CURATED: [&str; 1] = ["myna-diarization"];

/// The one sample rate providers accept: mono S16LE PCM.
pub const SAMPLE_RATE_HZ: u32 = 16_000;

/// The most speakers a provider tells apart.
pub const MAX_SPEAKERS: u32 = 8;

/// Maximum gap (seconds) between two turns of the same speaker that are merged
/// when a streaming window edge splits a single continuous turn.
pub const WINDOW_EDGE_MERGE_GAP_S: f64 = 0.08;

/// Maximum distance (seconds) to snap a word sitting in a tiny inter-turn gap
/// onto the nearest speaker turn.
const NEAREST_TURN_SNAP_S: f64 = 0.5;

/// Operating mode of a diarization session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiarizationMode {
    /// Full-file offline pass on commit (highest accuracy, lowest CPU).
    Offline,
    /// Streaming 1.04 s latency mode for live captions.
    Live,
}

/// One speaker turn in session-relative seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeakerTurn {
    pub start: f64,
    pub end: f64,
    /// Raw 0-based speaker index from the engine, or 1-based display index
    /// after [`renumber_speakers`].
    pub speaker: u32,
}

/// Provider capabilities reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiarizationCapabilities {
    pub protocol: String,
    pub model: String,
    pub modes: Vec<DiarizationMode>,
    pub sample_rate_hz: u32,
    pub max_speakers: u32,
}

/// Client -> server JSON control frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientMessage {
    #[serde(rename = "capabilities")]
    Capabilities,
    #[serde(rename = "session.start")]
    SessionStart {
        mode: DiarizationMode,
        sample_rate_hz: u32,
    },
    #[serde(rename = "audio.commit")]
    AudioCommit,
}

/// Server -> client JSON frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMessage {
    #[serde(rename = "capabilities")]
    Capabilities {
        protocol: String,
        model: String,
        modes: Vec<DiarizationMode>,
        sample_rate_hz: u32,
        max_speakers: u32,
    },
    #[serde(rename = "session.ready")]
    SessionReady {
        protocol: String,
        mode: DiarizationMode,
    },
    #[serde(rename = "turns")]
    Turns { turns: Vec<SpeakerTurn> },
    #[serde(rename = "done")]
    Done { turns: Vec<SpeakerTurn> },
    #[serde(rename = "error")]
    Error { code: String, message: String },
}

/// Merge adjacent or overlapping turns from the same speaker whose gap is at
/// most `max_gap_s` seconds (e.g. a turn split across a Sortformer window
/// boundary). Drops degenerate turns (`end <= start`).
pub fn merge_adjacent_turns(mut turns: Vec<SpeakerTurn>, max_gap_s: f64) -> Vec<SpeakerTurn> {
    turns.retain(|t| t.end > t.start && t.start.is_finite() && t.end.is_finite());
    turns.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.end.total_cmp(&b.end))
            .then_with(|| a.speaker.cmp(&b.speaker))
    });

    let mut merged: Vec<SpeakerTurn> = Vec::with_capacity(turns.len());
    for turn in turns {
        // Find the most recent turn for the same speaker that can absorb this one.
        if let Some(prev) = merged
            .iter_mut()
            .rev()
            .find(|p| p.speaker == turn.speaker && turn.start <= p.end + max_gap_s)
        {
            if turn.end > prev.end {
                prev.end = turn.end;
            }
        } else {
            merged.push(turn);
        }
    }
    merged.sort_by(|a, b| a.start.total_cmp(&b.start));
    merged
}

/// A word (or short segment) attributed to a 1-based speaker number.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttributedWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// 1-based speaker index in order of first speech (`1..=N`).
    pub speaker: u32,
}

/// Summary of one speaker in a finished transcript, used by Settings' rename UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerSummary {
    /// 1-based speaker index (`1..=N`).
    pub id: u32,
    /// Default label (`"Speaker N"`).
    pub default_label: String,
    /// Short sample of this speaker's first words.
    pub sample: String,
}

/// One paragraph turn in a formatted speaker-labelled transcript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptParagraph {
    /// 1-based speaker index (`1..=N`).
    pub speaker: u32,
    /// Joined text of this turn (without the `"Speaker N: "` prefix).
    pub text: String,
}

/// Structured diarized transcript result that can be re-rendered immediately
/// whenever the user renames a speaker in Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerTranscript {
    /// Distinct speakers in order of first speech (`id = 1..=N`).
    pub speakers: Vec<SpeakerSummary>,
    /// Ordered speaker paragraphs.
    pub paragraphs: Vec<TranscriptParagraph>,
}

impl SpeakerTranscript {
    /// Render the transcript using `names` (mapping 1-based speaker id ->
    /// custom name). An empty or whitespace-only custom name falls back to
    /// `"Speaker N"`. If there are fewer than 2 distinct speakers, no labels
    /// are emitted at all.
    pub fn render(&self, names: &HashMap<u32, String>) -> String {
        if self.speakers.len() < 2 {
            return self
                .paragraphs
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
        }
        self.paragraphs
            .iter()
            .map(|p| {
                let label = resolved_speaker_name(p.speaker, names);
                format!("{label}: {}", p.text)
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// Resolve the display label for 1-based `speaker_id`: trimmed custom name if
/// non-empty, else `"Speaker {speaker_id}"`.
pub fn resolved_speaker_name<S: std::hash::BuildHasher>(
    speaker_id: u32,
    names: &HashMap<u32, String, S>,
) -> String {
    if let Some(custom) = names.get(&speaker_id) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    format!("Speaker {speaker_id}")
}

/// Pick the raw speaker id whose turn holds the largest overlap with
/// `[word_start, word_end]`. If no turn overlaps, snaps to the nearest turn
/// within [`NEAREST_TURN_SNAP_S`], else returns `fallback`.
pub fn speaker_for_span(
    word_start: f64,
    word_end: f64,
    turns: &[SpeakerTurn],
    fallback: Option<u32>,
) -> Option<u32> {
    let mut best_speaker: Option<u32> = None;
    let mut best_overlap = 0.0_f64;

    for turn in turns {
        let lo = word_start.max(turn.start);
        let hi = word_end.min(turn.end);
        let overlap = hi - lo;
        if overlap > best_overlap {
            best_overlap = overlap;
            best_speaker = Some(turn.speaker);
        }
    }
    if best_speaker.is_some() {
        return best_speaker;
    }

    // Word fell in a small inter-turn gap: snap to nearest turn within tolerance.
    let mid = f64::midpoint(word_start, word_end);
    let mut nearest: Option<(f64, u32)> = None;
    for turn in turns {
        let dist = if mid < turn.start {
            turn.start - mid
        } else if mid > turn.end {
            mid - turn.end
        } else {
            0.0
        };
        if dist <= NEAREST_TURN_SNAP_S && nearest.is_none_or(|(best_d, _)| dist < best_d) {
            nearest = Some((dist, turn.speaker));
        }
    }
    nearest.map(|(_, s)| s).or(fallback)
}

/// Match timed words (`Segment`s) onto speaker turns and renumber speakers
/// `1..=N` in order of first speech.
pub fn attribute_words(words: &[Segment], turns: &[SpeakerTurn]) -> Vec<AttributedWord> {
    let Some(first_turn) = turns.first() else {
        return Vec::new();
    };
    if words.is_empty() {
        return Vec::new();
    }

    let mut raw_to_display: HashMap<u32, u32> = HashMap::new();
    let mut next_id: u32 = 1;
    let mut last_raw: Option<u32> = None;
    let mut out = Vec::with_capacity(words.len());

    for seg in words {
        let text = seg.text.trim();
        if text.is_empty() {
            continue;
        }
        let raw =
            speaker_for_span(seg.start, seg.end, turns, last_raw).unwrap_or(first_turn.speaker);
        last_raw = Some(raw);
        let display = *raw_to_display.entry(raw).or_insert_with(|| {
            let id = next_id;
            next_id += 1;
            id
        });
        out.push(AttributedWord {
            start: seg.start,
            end: seg.end,
            text: text.to_owned(),
            speaker: display,
        });
    }
    out
}

/// Build a [`SpeakerTranscript`] from attributed words, grouping consecutive
/// words by the same speaker into paragraphs and extracting a short sample
/// (up to ~60 chars) of each speaker's first words for Settings' rename UI.
pub fn build_speaker_transcript(words: &[AttributedWord]) -> SpeakerTranscript {
    let mut paragraphs: Vec<TranscriptParagraph> = Vec::new();
    let mut samples: HashMap<u32, Vec<String>> = HashMap::new();
    let mut speaker_order: Vec<u32> = Vec::new();

    for w in words {
        let sample_words = samples.entry(w.speaker).or_insert_with(|| {
            speaker_order.push(w.speaker);
            Vec::new()
        });
        let cur_len: usize = sample_words.iter().map(|s| s.len() + 1).sum();
        if cur_len < 60 {
            sample_words.push(w.text.clone());
        }
        if let Some(last) = paragraphs.last_mut().filter(|p| p.speaker == w.speaker) {
            append_word(&mut last.text, &w.text);
        } else {
            paragraphs.push(TranscriptParagraph {
                speaker: w.speaker,
                text: w.text.clone(),
            });
        }
    }

    let speakers = speaker_order
        .into_iter()
        .map(|id| {
            let mut sample = String::new();
            if let Some(ws) = samples.get(&id) {
                for w in ws {
                    append_word(&mut sample, w);
                }
            }
            SpeakerSummary {
                id,
                default_label: format!("Speaker {id}"),
                sample,
            }
        })
        .collect();

    SpeakerTranscript {
        speakers,
        paragraphs,
    }
}

/// One speaker turn mapped to UTF-8 byte offsets within a caption's settled
/// text (`text[..stable]`). Unsettled words after `stable` carry no turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionSpeakerTurn {
    /// 1-based speaker index in order of first speech (`1..=N`).
    pub speaker: u32,
    /// Start UTF-8 byte offset in `Caption.text`.
    pub start: usize,
    /// End UTF-8 byte offset in `Caption.text` (`<= stable`).
    pub end: usize,
}

/// Align attributed timed words against the settled portion (`text[..stable]`)
/// of a live caption, merging consecutive words from the same speaker into
/// contiguous UTF-8 byte ranges. Overlap picks the turn holding most of each
/// word; unsettled words outside `settled` never appear in the result.
pub fn align_caption_turns(
    settled: &str,
    words: &[Segment],
    turns: &[SpeakerTurn],
) -> Vec<CaptionSpeakerTurn> {
    let attributed = attribute_words(words, turns);
    if settled.is_empty() || attributed.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<CaptionSpeakerTurn> = Vec::new();
    let mut cursor: usize = 0;

    for w in attributed {
        let needle = w.text.trim();
        if needle.is_empty() {
            continue;
        }
        let Some(rest) = settled.get(cursor..) else {
            break;
        };
        let Some(rel) = rest.find(needle) else {
            continue;
        };
        let start = cursor + rel;
        let end = start + needle.len();
        cursor = end;

        if let Some(last) = out.last_mut().filter(|t| t.speaker == w.speaker) {
            last.end = end;
        } else {
            out.push(CaptionSpeakerTurn {
                speaker: w.speaker,
                start,
                end,
            });
        }
    }
    out
}

/// How many of `words`, from the first, were said in `text`: those are spent
/// once `text` has left the caption, and would only be found again in later
/// words that happen to be the same.
pub fn words_said(text: &str, words: &[Segment]) -> usize {
    let (mut cursor, mut said) = (0, 0);
    for (n, word) in words.iter().enumerate() {
        let needle = word.text.trim();
        let found = text.get(cursor..).and_then(|rest| rest.find(needle));
        if let Some(at) = found.filter(|_| !needle.is_empty()) {
            cursor += at + needle.len();
            said = n + 1;
        }
    }
    said
}

/// Append `word` to `dest` with natural spacing (no space before closing
/// punctuation).
fn append_word(dest: &mut String, word: &str) {
    if dest.is_empty() {
        dest.push_str(word);
        return;
    }
    let no_leading_space = word.starts_with(['.', ',', '!', '?', ';', ':', ')', ']', '”', '’']);
    if !no_leading_space {
        dest.push(' ');
    }
    dest.push_str(word);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            start,
            end,
            text: text.to_owned(),
            score: None,
        }
    }

    fn turn(start: f64, end: f64, speaker: u32) -> SpeakerTurn {
        SpeakerTurn {
            start,
            end,
            speaker,
        }
    }

    #[test]
    fn merges_window_edge_split_turns_for_same_speaker() {
        let raw = vec![
            turn(0.0, 1.04, 2),
            turn(1.04, 2.08, 2),
            turn(2.12, 3.00, 2), // within 0.08s gap
            turn(3.50, 4.50, 2), // separate turn (> 0.08s)
            turn(1.50, 2.20, 0), // overlapping other speaker
        ];
        let merged = merge_adjacent_turns(raw, WINDOW_EDGE_MERGE_GAP_S);
        assert_eq!(
            merged,
            vec![turn(0.0, 3.00, 2), turn(1.50, 2.20, 0), turn(3.50, 4.50, 2),]
        );
    }

    #[test]
    fn word_overlap_picks_turn_holding_most_of_word() {
        let turns = vec![turn(0.0, 1.0, 3), turn(1.0, 2.5, 1)];
        // Word spans 0.8..1.6 -> 0.2s in spk 3, 0.6s in spk 1 => spk 1 wins.
        assert_eq!(speaker_for_span(0.8, 1.6, &turns, None), Some(1));
        // Word spans 0.2..1.1 -> 0.8s in spk 3, 0.1s in spk 1 => spk 3 wins.
        assert_eq!(speaker_for_span(0.2, 1.1, &turns, None), Some(3));
    }

    #[test]
    fn single_speaker_omits_labels_entirely() {
        let words = vec![seg(0.1, 0.4, "Hello"), seg(0.5, 0.9, "there.")];
        let turns = vec![turn(0.0, 1.0, 4)];
        let attributed = attribute_words(&words, &turns);
        let transcript = build_speaker_transcript(&attributed);
        assert_eq!(transcript.speakers.len(), 1);
        assert_eq!(transcript.render(&HashMap::new()), "Hello there.");
    }

    #[test]
    fn two_speakers_numbered_in_order_of_first_speech_and_renamable() {
        let words = vec![
            seg(0.1, 0.4, "Hi"),
            seg(0.45, 0.8, "Alice."),
            seg(1.1, 1.5, "Hey"),
            seg(1.55, 1.9, "Bob!"),
            seg(2.1, 2.5, "Ready?"),
        ];
        // Raw speaker 5 speaks first -> Speaker 1; raw speaker 2 speaks second -> Speaker 2.
        let turns = vec![turn(0.0, 1.0, 5), turn(1.0, 2.0, 2), turn(2.0, 3.0, 5)];
        let attributed = attribute_words(&words, &turns);
        let transcript = build_speaker_transcript(&attributed);

        assert_eq!(transcript.speakers.len(), 2);
        assert_eq!(transcript.speakers[0].default_label, "Speaker 1");
        assert_eq!(transcript.speakers[0].sample, "Hi Alice. Ready?");
        assert_eq!(transcript.speakers[1].default_label, "Speaker 2");
        assert_eq!(transcript.speakers[1].sample, "Hey Bob!");

        assert_eq!(
            transcript.render(&HashMap::new()),
            "Speaker 1: Hi Alice.\n\nSpeaker 2: Hey Bob!\n\nSpeaker 1: Ready?"
        );

        // Rename Speaker 2 -> "Alice", empty name on Speaker 1 reverts to "Speaker 1".
        let mut names = HashMap::new();
        names.insert(1, "   ".to_owned());
        names.insert(2, "Alice".to_owned());
        assert_eq!(
            transcript.render(&names),
            "Speaker 1: Hi Alice.\n\nAlice: Hey Bob!\n\nSpeaker 1: Ready?"
        );

        // Two speakers may share the same custom name.
        names.insert(1, "Host".to_owned());
        names.insert(2, "Host".to_owned());
        assert_eq!(
            transcript.render(&names),
            "Host: Hi Alice.\n\nHost: Hey Bob!\n\nHost: Ready?"
        );
    }

    #[test]
    fn wire_messages_round_trip() {
        let start = ClientMessage::SessionStart {
            mode: DiarizationMode::Live,
            sample_rate_hz: 16_000,
        };
        let encoded = serde_json::to_string(&start).unwrap();
        assert!(encoded.contains("\"type\":\"session.start\""));
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&encoded).ok(),
            Some(start)
        );

        let done = ServerMessage::Done {
            turns: vec![turn(0.0, 1.5, 0)],
        };
        let encoded = serde_json::to_string(&done).unwrap();
        assert!(encoded.contains("\"type\":\"done\""));
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&encoded).ok(),
            Some(done)
        );
    }

    #[test]
    fn words_that_left_the_caption_are_spent() {
        let words = [
            seg(0.0, 0.4, "the"),
            seg(0.5, 0.8, "cat."),
            seg(1.0, 1.4, "the"),
            seg(1.5, 1.8, "dog."),
        ];
        let turns = [turn(0.0, 0.9, 0), turn(0.9, 2.0, 1)];
        // Not dropped, the first speaker's "the" claims the second's.
        assert_eq!(align_caption_turns("the dog.", &words, &turns).len(), 2);
        let spent = words_said("the cat.", &words);
        assert_eq!(spent, 2);
        let left = align_caption_turns("the dog.", &words[spent..], &turns);
        assert_eq!(left.len(), 1);
        assert_eq!((left[0].start, left[0].end), (0, 8));
        assert_eq!(words_said("", &words), 0);
    }

    #[test]
    fn align_caption_turns_maps_settled_words_and_ignores_unsettled_tail() {
        let words = vec![
            seg(0.1, 0.4, "Hello"),
            seg(0.45, 0.8, "there."),
            seg(1.1, 1.4, "Hi"),
            seg(1.45, 1.8, "back."),
            seg(2.1, 2.5, "Unsettled"),
        ];
        let turns = vec![turn(0.0, 1.0, 2), turn(1.0, 2.0, 0), turn(2.0, 3.0, 2)];
        let settled = "Hello there. Hi back.";
        let mapped = align_caption_turns(settled, &words, &turns);
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[0].speaker, 1);
        assert_eq!(
            settled.get(mapped[0].start..mapped[0].end),
            Some("Hello there.")
        );
        assert_eq!(mapped[1].speaker, 2);
        assert_eq!(
            settled.get(mapped[1].start..mapped[1].end),
            Some("Hi back.")
        );
    }
}
