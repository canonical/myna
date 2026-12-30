//! The [`Chime`] that plays Myna's own cues (`myna_audio::cues`), and the
//! [`Previewer`] that
//! plays a whole set when Myna Settings asks for it.
//!
//! Playing happens on a thread of its own, one job at a time: a cue takes as
//! long as its sound, and the controller must not wait for it. A cue that
//! cannot be played is logged and dropped; dictation never depends on it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use myna_audio::cues;
use myna_audio::playback::{self, Clip};
use myna_core::SoundSet;

use super::quiet::{Quiet, TAIL};
use super::{Chime, Cue};
use crate::live::Live;

/// Jobs waiting behind the one playing; more than a session's worth is a
/// burst, and the excess is dropped.
const BACKLOG: usize = 3;

/// A preview plays the cues in a session's order.
const PREVIEW: [Cue; 3] = [Cue::Start, Cue::Stop, Cue::Error];

/// The silence between a preview's cues, so each is heard as its own event.
const PREVIEW_GAP: Duration = Duration::from_millis(500);

fn decode(set: SoundSet, cue: Cue) -> Result<Clip, String> {
    cues::clip(set, cue).map_err(|e| e.to_string())
}

enum Job {
    /// A session cue, from the set in force when it plays.
    Cue(Cue),
    /// Every cue of one set, in order.
    Preview(SoundSet),
}

#[derive(Debug)]
pub struct Player {
    jobs: mpsc::SyncSender<Job>,
    quiet: Quiet,
    previewing: Arc<AtomicBool>,
    /// Whether the cue is played where the microphone cannot hear it.
    in_ear: fn() -> bool,
}

impl Player {
    /// Start the player thread, playing through `PipeWire` from whichever set
    /// `set` holds at each cue.
    pub fn spawn(set: Live<SoundSet>) -> std::io::Result<Self> {
        let mut player = Self::spawn_with(
            set,
            |clip| playback::play(clip).map_err(|e| e.to_string()),
            std::thread::sleep,
        )?;
        player.in_ear = myna_audio::output::cue_stays_out_of_mic;
        Ok(player)
    }

    /// A player with `output` in place of `PipeWire` and no real pauses, for
    /// tests of what drives it.
    #[cfg(test)]
    pub(crate) fn spawn_with_output(
        set: Live<SoundSet>,
        output: impl FnMut(&Clip) -> Result<(), String> + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_with(set, output, |_| {})
    }

    fn spawn_with(
        set: Live<SoundSet>,
        mut output: impl FnMut(&Clip) -> Result<(), String> + Send + 'static,
        pause: impl Fn(Duration) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::sync_channel::<Job>(BACKLOG);
        let previewing = Arc::new(AtomicBool::new(false));
        let quiet = Quiet::default();
        let mut play = {
            let quiet = quiet.clone();
            move |set: SoundSet, cue: Cue, session: bool| {
                let played = decode(set, cue).and_then(|clip| output(&clip));
                if session && cue == Cue::Start {
                    quiet.end(if played.is_ok() { TAIL } else { Duration::ZERO });
                }
                if let Err(why) = played {
                    myna_core::info_log!("sound", "{set:?} {cue:?} cue not played: {why}");
                }
            }
        };
        std::thread::Builder::new()
            .name("myna-sound".into())
            .spawn({
                let previewing = Arc::clone(&previewing);
                move || {
                    for job in queue {
                        match job {
                            Job::Cue(cue) => play(set.get(), cue, true),
                            Job::Preview(preview) => {
                                for (i, cue) in PREVIEW.into_iter().enumerate() {
                                    if i > 0 {
                                        pause(PREVIEW_GAP);
                                    }
                                    play(preview, cue, false);
                                }
                                previewing.store(false, Ordering::Release);
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            jobs,
            quiet,
            previewing,
            in_ear: || false,
        })
    }

    /// The gate that is open while the start cue can be heard by the
    /// microphone.
    pub fn quiet(&self) -> Quiet {
        self.quiet.clone()
    }

    /// A handle that previews sets on this player, for the D-Bus object.
    pub fn previewer(&self) -> Previewer {
        Previewer {
            jobs: self.jobs.clone(),
            previewing: Arc::clone(&self.previewing),
        }
    }
}

impl Chime for Player {
    fn play(&self, cue: Cue) {
        if cue == Cue::Start {
            let mark = self.quiet.begin();
            let (quiet, in_ear) = (self.quiet.clone(), self.in_ear);
            std::thread::spawn(move || {
                let worn = in_ear();
                myna_core::dbg_log!("sound", "start cue in the ear: {worn}");
                if worn {
                    quiet.release(mark);
                }
            });
        }
        if let Err(err) = self.jobs.try_send(Job::Cue(cue)) {
            myna_core::dbg_log!("sound", "cue dropped: {err}");
            self.quiet.end(Duration::ZERO);
        }
    }
}

/// Plays a whole set, start, stop and error, on the daemon's player.
#[derive(Debug, Clone)]
pub struct Previewer {
    jobs: mpsc::SyncSender<Job>,
    previewing: Arc<AtomicBool>,
}

/// A preview is already queued or playing, or the player is backlogged.
/// Refused rather than queued: a second press would replay the set over the
/// end of the first.
#[derive(Debug, PartialEq, Eq)]
pub struct PreviewBusy;

impl Previewer {
    pub fn preview(&self, set: SoundSet) -> Result<(), PreviewBusy> {
        if self.previewing.swap(true, Ordering::AcqRel) {
            return Err(PreviewBusy);
        }
        if self.jobs.try_send(Job::Preview(set)).is_err() {
            self.previewing.store(false, Ordering::Release);
            return Err(PreviewBusy);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const CUES: [Cue; 3] = [Cue::Start, Cue::Stop, Cue::Error];

    /// What the output was handed, as (sample count, first samples) so two
    /// clips compare without holding whole buffers.
    fn fingerprint(clip: &Clip) -> (usize, Vec<f32>) {
        (clip.samples().len(), clip.samples()[..4800].to_vec())
    }

    fn expected(set: SoundSet, cue: Cue) -> (usize, Vec<f32>) {
        fingerprint(&decode(set, cue).unwrap())
    }

    type Heard = mpsc::Receiver<(usize, Vec<f32>)>;

    /// A player whose output reports each clip and whose pauses are recorded
    /// instead of slept.
    fn recording_player(set: Live<SoundSet>) -> (Player, Heard, Arc<Mutex<Vec<Duration>>>) {
        let (played, heard) = mpsc::channel();
        let pauses = Arc::new(Mutex::new(Vec::new()));
        let sound_player = Player::spawn_with(
            set,
            move |clip| {
                played.send(fingerprint(clip)).unwrap();
                Ok(())
            },
            {
                let pauses = Arc::clone(&pauses);
                move |gap| pauses.lock().unwrap().push(gap)
            },
        )
        .unwrap();
        (sound_player, heard, pauses)
    }

    fn next(heard: &Heard) -> (usize, Vec<f32>) {
        heard
            .recv_timeout(Duration::from_secs(5))
            .expect("a clip plays")
    }

    /// Each cue reaches the output as its own clip, in order, and one that
    /// fails to play does not stop the ones after it.
    #[test]
    fn the_player_plays_each_cue_in_turn_past_a_failure() {
        let (played, heard) = mpsc::channel();
        let mut first = true;
        let chime = Player::spawn_with(
            Live::new(SoundSet::Myna),
            move |clip| {
                played.send(fingerprint(clip)).unwrap();
                if std::mem::take(&mut first) {
                    return Err("no sink".into());
                }
                Ok(())
            },
            |_| {},
        )
        .unwrap();

        for cue in CUES {
            chime.play(cue);
        }
        for cue in CUES {
            assert_eq!(next(&heard), expected(SoundSet::Myna, cue));
        }
    }

    /// A cue played in the ear is not silenced; one the microphone hears is.
    #[test]
    fn the_start_cue_is_silenced_unless_it_is_played_in_the_ear() {
        let (mut chime, heard, _) = recording_player(Live::new(SoundSet::Myna));
        chime.in_ear = || false;
        chime.play(Cue::Start);
        next(&heard);
        assert!(
            chime.quiet().muted(),
            "the tail after the cue keeps it silenced"
        );

        let (mut chime, heard, _) = recording_player(Live::new(SoundSet::Myna));
        chime.in_ear = || true;
        let quiet = chime.quiet();
        chime.play(Cue::Start);
        next(&heard);
        let waited = std::time::Instant::now();
        while quiet.muted() && waited.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            waited.elapsed() < TAIL,
            "released at once, not after the tail"
        );
    }

    /// A set picked in Settings is heard from the next cue, no restart.
    #[test]
    fn a_cue_plays_from_the_set_in_force_when_it_plays() {
        let set = Live::new(SoundSet::Myna);
        let (chime, heard, _) = recording_player(set.clone());
        chime.play(Cue::Start);
        assert_eq!(next(&heard), expected(SoundSet::Myna, Cue::Start));
        set.set(SoundSet::Hum);
        chime.play(Cue::Stop);
        assert_eq!(next(&heard), expected(SoundSet::Hum, Cue::Stop));
    }

    /// A preview plays the set it names, whatever the setting holds, as
    /// start, stop and error with a gap before each but the first.
    #[test]
    fn a_preview_plays_the_named_set_in_session_order_with_gaps() {
        let (player, heard, pauses) = recording_player(Live::new(SoundSet::Myna));
        assert_eq!(player.previewer().preview(SoundSet::Tine), Ok(()));
        for cue in CUES {
            assert_eq!(next(&heard), expected(SoundSet::Tine, cue));
        }
        assert_eq!(*pauses.lock().unwrap(), [PREVIEW_GAP, PREVIEW_GAP]);
    }

    /// A second preview while one plays is refused, not stacked; once the
    /// first has finished the next is welcome.
    #[test]
    fn a_preview_during_a_preview_is_refused_until_it_ends() {
        let (gate, opened) = mpsc::channel::<()>();
        let (played, heard) = mpsc::channel();
        let sound_player = Player::spawn_with(
            Live::new(SoundSet::Myna),
            move |clip| {
                // The test ends with the gate dropped, mid-preview.
                if opened.recv().is_err() {
                    return Ok(());
                }
                played.send(fingerprint(clip)).unwrap();
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        let previewer = sound_player.previewer();

        assert_eq!(previewer.preview(SoundSet::Hum), Ok(()));
        assert_eq!(previewer.preview(SoundSet::Tine), Err(PreviewBusy));
        for cue in CUES {
            gate.send(()).unwrap();
            assert_eq!(next(&heard), expected(SoundSet::Hum, cue));
        }
        // The flag clears just after the last clip; give the thread a moment.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while previewer.preview(SoundSet::Tine).is_err() {
            assert!(std::time::Instant::now() < deadline, "preview never freed");
            std::thread::yield_now();
        }
        gate.send(()).unwrap();
        assert_eq!(next(&heard), expected(SoundSet::Tine, Cue::Start));
    }

    /// The microphone is muted from the moment the start cue is queued until
    /// its output returns and the tail has passed; a stop cue never mutes.
    #[test]
    fn the_start_cue_holds_the_gate_until_its_output_returns() {
        let (release, held) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel::<()>();
        let player = Player::spawn_with(
            Live::new(SoundSet::Myna),
            move |_| {
                started.send(()).unwrap();
                held.recv().map_err(|e| e.to_string())
            },
            |_| {},
        )
        .unwrap();
        let quiet = player.quiet();
        assert!(!quiet.muted());
        player.play(Cue::Start);
        assert!(quiet.muted(), "muted as soon as the cue is queued");
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(quiet.muted(), "muted while it sounds");
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while quiet.muted() {
            assert!(std::time::Instant::now() < deadline, "never unmuted");
            std::thread::sleep(Duration::from_millis(10));
        }
        player.play(Cue::Stop);
        assert!(!quiet.muted(), "a stop cue is not muted");
    }

    /// A full backlog refuses the preview and does not leave it marked as
    /// playing, or no preview would ever be accepted again.
    #[test]
    fn a_backlogged_player_refuses_a_preview_and_recovers() {
        let (gate, opened) = mpsc::channel::<()>();
        let player = Player::spawn_with(
            Live::new(SoundSet::Myna),
            move |_| {
                opened.recv().map_err(|e| e.to_string())?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        // One playing (blocked on the gate) and BACKLOG waiting.
        player.play(Cue::Start);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut queued = 0;
        while queued < BACKLOG {
            assert!(std::time::Instant::now() < deadline, "backlog never filled");
            if player.jobs.try_send(Job::Cue(Cue::Stop)).is_ok() {
                queued += 1;
            }
        }
        let previewer = player.previewer();
        assert_eq!(previewer.preview(SoundSet::Hum), Err(PreviewBusy));
        assert!(!previewer.previewing.load(Ordering::Acquire));
        drop(gate);
    }
}
