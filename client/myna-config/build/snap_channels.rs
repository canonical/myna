// Which snap channel Settings installs from: data/snap-channels, one
// `<flavour> <channel>` line per PPA the deb is built for.

// What a build that stages no flavour is: the release PPA's, the tree's.
pub(crate) const DEFAULT_FLAVOUR: &str = "ppa";

const RISKS: [&str; 4] = ["stable", "candidate", "beta", "edge"];

pub(crate) fn channel_for(table: &str, flavour: &str) -> Result<String, String> {
    let mut found = None;
    for line in table.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(name), Some(channel), None) = (words.next(), words.next(), words.next()) else {
            return Err(format!(
                "data/snap-channels: {line:?} is not <flavour> <channel>"
            ));
        };
        if name != flavour {
            continue;
        }
        if !is_channel(channel) {
            return Err(format!(
                "data/snap-channels: {channel:?} is not <track>/<risk>[/<branch>]"
            ));
        }
        if found.replace(channel.to_owned()).is_some() {
            return Err(format!("data/snap-channels names {flavour} twice"));
        }
    }
    found.ok_or_else(|| format!("data/snap-channels has no channel for the {flavour} flavour"))
}

// The form snapd reports as tracking-channel, so Diagnostics can compare.
fn is_channel(channel: &str) -> bool {
    let parts: Vec<&str> = channel.split('/').collect();
    let word = |part: &&str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    matches!(parts.len(), 2 | 3)
        && parts.iter().all(word)
        && parts.get(1).is_some_and(|risk| RISKS.contains(risk))
}

#[cfg_attr(
    test,
    expect(dead_code, reason = "tests include this file for channel_for alone")
)]
pub(crate) fn emit(manifest: &std::path::Path) {
    let table_path = manifest.join("data/snap-channels");
    println!("cargo:rerun-if-changed={}", table_path.display());
    // The deb's debian/rules exports the PPA's flavour.
    println!("cargo:rerun-if-env-changed=MYNA_SNAP_FLAVOUR");
    let flavour = std::env::var("MYNA_SNAP_FLAVOUR").unwrap_or_else(|_| DEFAULT_FLAVOUR.to_owned());
    #[expect(
        clippy::panic,
        reason = "build script aborts compilation when the channel cannot be resolved"
    )]
    let channel = std::fs::read_to_string(&table_path)
        .map_err(|error| format!("{}: {error}", table_path.display()))
        .and_then(|table| channel_for(&table, &flavour))
        .unwrap_or_else(|error| panic!("{error}"));
    println!("cargo:rustc-env=MYNA_SNAP_CHANNEL={channel}");
}
