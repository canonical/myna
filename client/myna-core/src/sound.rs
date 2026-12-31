//! The sets of session cues, by the names the settings schema gives them.

/// A set of start, stop and error cues (`sound-set`). The default is the
/// schema's, and what a machine with no schema installed gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SoundSet {
    /// Whistled chirps, after the bird.
    Myna,
    /// A struck bar.
    Tine,
    /// The pitch contours of spoken backchannels.
    Hum,
    /// A marimba's rising fifth: Myna's first cues.
    Marimba,
    /// Water drops.
    Drop,
    /// A walkie-talkie.
    Radio,
    /// A plucked koto.
    Koto,
    /// One dry tap, the shortest set: the microphone is muted while the
    /// start cue plays, so the shorter the cue the less speech is lost.
    #[default]
    Dot,
}

impl SoundSet {
    /// Every set, in schema order.
    pub const ALL: [Self; 8] = [
        Self::Myna,
        Self::Tine,
        Self::Hum,
        Self::Marimba,
        Self::Drop,
        Self::Radio,
        Self::Koto,
        Self::Dot,
    ];

    /// The schema enum nick.
    pub fn nick(self) -> &'static str {
        match self {
            Self::Myna => "myna",
            Self::Tine => "tine",
            Self::Hum => "hum",
            Self::Marimba => "marimba",
            Self::Drop => "drop",
            Self::Radio => "radio",
            Self::Koto => "koto",
            Self::Dot => "dot",
        }
    }

    /// The set a nick names; `None` for one this build does not know.
    pub fn from_nick(nick: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|set| set.nick() == nick)
    }
}
