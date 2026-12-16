#![expect(
    clippy::print_stdout,
    reason = "integration test includes build/snap_channels.rs which emits cargo directives"
)]

// Not `#[path]`: a path through tests/ falls under cargo-llvm-cov's default
// ignore and the module vanishes from coverage.
mod snap_channels {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/build/snap_channels.rs"
    ));
}

use snap_channels::{DEFAULT_FLAVOUR, channel_for};

const TABLE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/data/snap-channels"));

#[test]
fn the_edge_ppa_installs_the_snaps_built_from_main() {
    assert_eq!(
        channel_for(TABLE, "edge"),
        Ok("latest/edge/main".to_owned())
    );
}

#[test]
fn the_release_ppa_and_the_tree_install_from_latest_edge() {
    assert_eq!(DEFAULT_FLAVOUR, "ppa");
    assert_eq!(channel_for(TABLE, "ppa"), Ok("latest/edge".to_owned()));
}

/// The deb's debian/rules names its PPA's flavour; the tree names none.
#[test]
fn this_build_installs_from_its_flavour_s_channel() {
    let flavour = option_env!("MYNA_SNAP_FLAVOUR").unwrap_or(DEFAULT_FLAVOUR);
    assert_eq!(
        myna_config::snap_install::INSTALL_CHANNEL,
        channel_for(TABLE, flavour).unwrap()
    );
}

#[test]
fn an_unknown_flavour_fails_the_build_naming_it() {
    let error = channel_for(TABLE, "beta").unwrap_err();
    assert!(error.contains("beta"), "{error}");
}

#[test]
fn comments_and_blank_lines_are_skipped() {
    let table = "# edge latest/stable\n\n  \nedge latest/edge/main\n";
    assert_eq!(
        channel_for(table, "edge"),
        Ok("latest/edge/main".to_owned())
    );
}

#[test]
fn a_flavour_named_twice_is_refused() {
    let table = "edge latest/edge/main\nedge latest/stable\n";
    assert!(channel_for(table, "edge").is_err());
}

#[test]
fn only_a_full_track_risk_branch_channel_is_taken() {
    for channel in [
        "latest/stable",
        "latest/candidate",
        "latest/beta",
        "latest/edge",
        "latest/edge/main",
        "latest/edge/rc1",
        "2.0/edge/fix-1.2_x",
    ] {
        let table = format!("ppa {channel}\n");
        assert_eq!(
            channel_for(&table, "ppa"),
            Ok(channel.to_owned()),
            "{channel}"
        );
    }
    for line in [
        "ppa edge",
        "ppa edge/main",
        "ppa latest/nightly",
        "ppa latest/edge/",
        "ppa /edge/main",
        "ppa latest/edge/main/x",
        "ppa latest/edge/ma in",
        "ppa latest/edge/main extra",
        "ppa latest/edge/\"main",
        "ppa latest/edge/main\\",
        "ppa latest/edge/mäin",
        "ppa",
    ] {
        assert!(channel_for(line, "ppa").is_err(), "{line}");
    }
}

/// Every channel Settings asks for comes from data/snap-channels: no code
/// outside the tests names one.
#[test]
fn no_code_names_a_channel_of_its_own() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let mut offenders = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            // Extracted unit-test modules are not production channel choices.
            if path.file_name().is_some_and(|name| name == "tests.rs")
                || path.extension().is_none_or(|ext| ext != "rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let code = text.split("#[cfg(test)]").next().unwrap_or_default();
            for (number, line) in code.lines().enumerate() {
                let line = line.trim_start();
                if line.starts_with("//") {
                    continue;
                }
                if ["latest/", "\"--edge\"", "\"edge\""]
                    .iter()
                    .any(|word| line.contains(word))
                {
                    offenders.push(format!("{}:{}: {line}", path.display(), number + 1));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
}
