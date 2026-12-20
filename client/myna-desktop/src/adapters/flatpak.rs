//! A daemon running as a Flatpak: confined, with the application id of its
//! `/.flatpak-info` as its portal identity.

use myna_core::packaging::{Kind, Packaging};

/// Where a Flatpak sandbox describes itself.
pub const INFO: &str = "/.flatpak-info";

/// The packaging `info` (the contents of [`INFO`]) describes.
pub fn identify(info: &str) -> Option<Packaging> {
    let mut in_application = false;
    let id = info.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('[') {
            in_application = line == "[Application]";
            return None;
        }
        in_application
            .then(|| line.strip_prefix("name="))
            .flatten()
            .filter(|id| !id.is_empty())
    })?;
    let run = |binary: &str| {
        ["flatpak", "run", &format!("--command={binary}"), id]
            .map(str::to_owned)
            .to_vec()
    };
    Some(Packaging {
        kind: Kind::Flatpak,
        portal_app_id: Some(id.to_owned()),
        hud: run("myna-hud"),
        captions: run("myna-captions"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_application_section_names_the_portal_identity() {
        let info = "[Runtime]\nname=org.gnome.Platform\n\n[Application]\nname=com.canonical.Myna\n";
        let got = identify(info).unwrap();
        assert_eq!(got.portal_app_id.as_deref(), Some("com.canonical.Myna"));
        assert_eq!(
            got.hud,
            ["flatpak", "run", "--command=myna-hud", "com.canonical.Myna"]
        );
    }

    #[test]
    fn a_file_without_an_application_is_no_flatpak() {
        assert_eq!(identify("[Runtime]\nname=x\n"), None);
        assert_eq!(identify(""), None);
    }
}
