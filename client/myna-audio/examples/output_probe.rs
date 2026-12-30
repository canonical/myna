//! Prints what the default output looks like to this process and whether the
//! start cue would be left in the ear. Run with `MYNA_DEBUG=1` to see the
//! properties the sandbox shows.

fn main() {
    println!("in the ear: {}", myna_audio::output::cue_stays_out_of_mic());
}
