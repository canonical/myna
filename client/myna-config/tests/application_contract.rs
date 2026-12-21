use std::process::Command as Process;

use myna_config::{APP_ID, Command, GETTEXT_DOMAIN, parse_args};

#[test]
fn application_identity_is_stable() {
    assert_eq!(APP_ID, "com.canonical.Myna.Config");
    assert_eq!(GETTEXT_DOMAIN, "myna-config");
}

#[test]
fn no_arguments_launches_the_application() {
    assert_eq!(parse_args(Vec::<String>::new()).unwrap(), Command::Launch);
}

#[test]
fn informational_arguments_are_recognized() {
    assert_eq!(
        parse_args(["--help".to_string()]).unwrap(),
        Command::PrintHelp
    );
    assert_eq!(parse_args(["-h".to_string()]).unwrap(), Command::PrintHelp);
    assert_eq!(
        parse_args(["--version".to_string()]).unwrap(),
        Command::PrintVersion
    );
}

#[test]
fn unknown_arguments_are_rejected() {
    let error = parse_args(["--unknown".to_string()]).unwrap_err();
    assert!(error.contains("--unknown"));
    assert!(error.contains("Usage:"));
}

#[test]
fn the_runtime_flag_is_taken_out_of_the_arguments() {
    use myna_control::runtime::RuntimeKind;
    let take = |args: &[&str]| {
        let mut args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let kind = myna_config::take_runtime(&mut args);
        (kind, args)
    };
    assert_eq!(
        take(&["--runtime", "native", "a.wav"]),
        (Ok(Some(RuntimeKind::Native)), vec!["a.wav".to_owned()])
    );
    assert_eq!(
        take(&["--runtime=snap"]),
        (Ok(Some(RuntimeKind::Snap)), Vec::new())
    );
    assert_eq!(take(&["--version"]).0, Ok(None));
    assert!(take(&["--runtime"]).0.is_err());
    assert!(take(&["--runtime", "deb"]).0.unwrap_err().contains("deb"));
}

/// App Center and GNOME Software describe the application from this file.
#[test]
fn appstream_metadata_names_the_application_and_validates() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/com.canonical.Myna.Config.metainfo.xml"
    );
    let metainfo = std::fs::read_to_string(path).expect("metainfo");
    assert!(metainfo.contains(&format!("<id>{APP_ID}</id>")));
    assert!(metainfo.contains(&format!(
        "<launchable type=\"desktop-id\">{APP_ID}.desktop</launchable>"
    )));
    assert!(metainfo.contains(&format!(
        "<translation type=\"gettext\">{GETTEXT_DOMAIN}</translation>"
    )));

    let output = Process::new("appstreamcli")
        .args(["validate", "--no-net", path])
        .output()
        .expect("run appstreamcli from the appstream package");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn files_on_the_command_line_are_transcribed() {
    let files = ["a.mp3".to_string(), "b b.wav".to_string()];
    assert_eq!(
        parse_args(files.clone()).unwrap(),
        Command::Open(files.to_vec())
    );
    assert!(parse_args(["a.mp3".to_string(), "--version".to_string()]).is_err());
    assert!(parse_args(["--version".to_string(), "a.mp3".to_string()]).is_err());
}
