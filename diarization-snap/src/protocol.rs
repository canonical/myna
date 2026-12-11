//! Wire types and window-edge turn merging for `myna-diarization-v1`.

use serde::{Deserialize, Serialize};

pub const PROTOCOL: &str = "myna-diarization-v1";
pub const SAMPLE_RATE_HZ: u32 = 16_000;
pub const MAX_SPEAKERS: u32 = 8;
pub const WINDOW_EDGE_MERGE_GAP_S: f64 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiarizationMode {
    Offline,
    Live,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeakerTurn {
    pub start: f64,
    pub end: f64,
    pub speaker: u32,
}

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

/// Merge consecutive or overlapping turns from the same speaker whose gap is at
/// most `max_gap_s` seconds (e.g. a turn split across a Sortformer window edge).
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

/// Decode little-endian 16-bit signed PCM bytes to normalized f32 samples.
pub fn s16le_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect()
}
