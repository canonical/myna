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
        myna_control::adapters::snap::install::INSTALL_CHANNEL,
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

/// Returns the prefix of `text` before the first inline `#[cfg(test)]`
/// module (`#[cfg(test)]` followed by `[pub(...)] mod <ident> {`).
///
/// Out-of-line module declarations (`#[cfg(test)] mod tests;`) and
/// single-item `#[cfg(test)]` attributes (`use`, `fn`, etc.) do not
/// truncate the file so production code that follows them is still scanned.
fn production_code(text: &str) -> &str {
    let mut offset = 0;
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            (start, line)
        })
        .collect();

    for (index, &(start, line)) in lines.iter().enumerate() {
        if line.trim() != "#[cfg(test)]" {
            continue;
        }
        let mut bracket_depth = 0usize;
        for &(_, next) in lines.get(index + 1..).unwrap_or(&[]) {
            let trimmed = next.trim();
            if bracket_depth > 0 {
                bracket_depth = update_bracket_depth(bracket_depth, trimmed);
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }
            if trimmed.starts_with("#[") {
                bracket_depth = update_bracket_depth(bracket_depth, trimmed);
                continue;
            }
            if is_inline_mod_header(trimmed) {
                return text.get(..start).unwrap_or(text);
            }
            break;
        }
    }
    text
}

fn update_bracket_depth(mut depth: usize, line: &str) -> usize {
    for byte in line.bytes() {
        match byte {
            b'[' => depth += 1,
            b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

fn is_inline_mod_header(trimmed: &str) -> bool {
    let rest = if let Some(after_pub) = trimmed.strip_prefix("pub(") {
        let Some((_, after_vis)) = after_pub.split_once(')') else {
            return false;
        };
        after_vis.trim_start()
    } else if let Some(after_pub) = trimmed.strip_prefix("pub") {
        if !after_pub.starts_with(char::is_whitespace) {
            return false;
        }
        after_pub.trim_start()
    } else {
        trimmed
    };

    let Some(after_mod) = rest.strip_prefix("mod") else {
        return false;
    };
    if !after_mod.starts_with(char::is_whitespace) {
        return false;
    }
    let after_mod = after_mod.trim_start();
    let after_ident = after_mod.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    after_ident.len() < after_mod.len() && after_ident.trim_start().starts_with('{')
}

fn channel_offenders(text: &str) -> Vec<(usize, &str)> {
    let mut offenders = Vec::new();
    for (number, line) in production_code(text).lines().enumerate() {
        let line = line.trim_start();
        if line.starts_with("//") {
            continue;
        }
        if ["latest/", "\"--edge\"", "\"edge\""]
            .iter()
            .any(|word| line.contains(word))
        {
            offenders.push((number + 1, line));
        }
    }
    offenders
}

#[test]
fn production_lines_after_out_of_line_cfg_test_are_scanned() {
    let source = "\
#[cfg(test)]
mod tests;

#[cfg(test)]
use crate::adapters::snap::snapd_client::SnapdError;

#[cfg(test)]
fn test_helper() {}

fn set_up_arguments() -> &'static str {
    \"--edge\"
}
";
    assert_eq!(channel_offenders(source), vec![(11, "\"--edge\"")]);
}

#[test]
fn inline_cfg_test_mod_is_skipped_while_preceding_production_code_is_scanned() {
    let source = "\
fn prod() -> &'static str {
    \"latest/edge\"
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = \"test\"
)]
pub(super) mod tests {
    const CHANNEL: &str = \"latest/stable\";
}
";
    assert_eq!(channel_offenders(source), vec![(2, "\"latest/edge\"")]);

    let clean = "\
fn prod() {}

#[cfg(test)]
mod tests {
    const CHANNEL: &str = \"latest/edge\";
}
";
    assert_eq!(channel_offenders(clean), <[(usize, &str); 0]>::default());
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
            for (number, line) in channel_offenders(&text) {
                offenders.push(format!("{}:{}: {line}", path.display(), number));
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
}
