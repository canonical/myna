//! The providers a native install publishes: one directory each, holding a
//! `provider.env` beside its socket, under the user's runtime directory and
//! the system's. A socket-activated provider is listed before it has started.

use std::path::{Path, PathBuf};

use myna_core::provider_env::{self, ROLE_SPEECH};

/// Where providers are searched for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderDirs(Vec<PathBuf>);

impl ProviderDirs {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self(dirs)
    }

    /// `MYNA_PROVIDER_DIRS` (colon-separated), else the Flatpak's, the user's
    /// runtime directory and the system's.
    pub fn from_env() -> Self {
        Self::from_vars(
            std::env::var("MYNA_PROVIDER_DIRS").ok().as_deref(),
            std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
            std::env::var("FLATPAK_ID").ok().as_deref(),
        )
    }

    fn from_vars(listed: Option<&str>, runtime: Option<&str>, flatpak_id: Option<&str>) -> Self {
        Self(provider_env::search_dirs(listed, runtime, flatpak_id))
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.0
    }
}

/// One provider as its `provider.env` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    pub id: String,
    pub role: String,
    pub dir: PathBuf,
}

/// Every provider published under `dirs`, the first directory's winning when
/// two publish one id.
pub fn scan(dirs: &ProviderDirs) -> Vec<Published> {
    let mut found: Vec<Published> = Vec::new();
    for dir in dirs.dirs() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut shares: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
        shares.sort();
        // A directory may itself be one provider's share.
        shares.push(dir.clone());
        for share in shares {
            if let Some(published) = read(&share)
                && !found.iter().any(|known| known.id == published.id)
            {
                found.push(published);
            }
        }
    }
    found
}

fn read(share: &Path) -> Option<Published> {
    let text = std::fs::read_to_string(share.join(provider_env::FILE)).ok()?;
    let env = provider_env::parse(&text)?;
    let id = env.get("PROVIDER_ID").filter(|id| !id.is_empty())?.clone();
    let role = env
        .get("ROLE")
        .cloned()
        .unwrap_or_else(|| ROLE_SPEECH.to_owned());
    Some(Published {
        id,
        role,
        dir: share.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-native-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn publish(dir: &Path, share: &str, env: &str) {
        let share = dir.join(share);
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("provider.env"), env).unwrap();
    }

    #[test]
    fn the_listed_directories_win_over_the_default_ones() {
        let dirs = ProviderDirs::from_vars(Some("/a::/b"), Some("/run/user/1000"), None);
        assert_eq!(dirs.dirs(), [PathBuf::from("/a"), PathBuf::from("/b")]);
        let dirs = ProviderDirs::from_vars(None, Some("/run/user/1000"), None);
        assert_eq!(
            dirs.dirs(),
            [
                PathBuf::from("/run/user/1000/myna/providers"),
                PathBuf::from("/run/myna/providers")
            ]
        );
        assert_eq!(
            ProviderDirs::from_vars(Some(""), None, None).dirs(),
            [PathBuf::from("/run/myna/providers")]
        );
    }

    #[test]
    fn a_flatpak_looks_where_its_daemon_publishes_before_the_default_ones() {
        let dirs =
            ProviderDirs::from_vars(None, Some("/run/user/1000"), Some("com.canonical.Myna"));
        assert_eq!(
            dirs.dirs(),
            [
                PathBuf::from("/run/user/1000/app/com.canonical.Myna/providers"),
                PathBuf::from("/run/user/1000/myna/providers"),
                PathBuf::from("/run/myna/providers")
            ]
        );
        let dirs = ProviderDirs::from_vars(None, Some("/run/user/1000"), Some(""));
        assert_eq!(dirs.dirs().len(), 2);
    }

    #[test]
    fn a_published_provider_is_found_with_its_role_and_a_missing_one_is_not() {
        let root = scratch("scan");
        publish(
            &root,
            "myna-whisper",
            "PROVIDER_ID=myna-whisper\nROLE=speech\n",
        );
        publish(&root, "myna-text", "PROVIDER_ID=myna-text\nROLE=text\n");
        publish(&root, "bare", "PROVIDER_ID=myna-bare\n");
        publish(&root, "broken", "ROLE=speech\n");
        let found = scan(&ProviderDirs::new(vec![root.clone(), root.join("absent")]));
        let ids: Vec<(&str, &str)> = found
            .iter()
            .map(|p| (p.id.as_str(), p.role.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("myna-bare", "speech"),
                ("myna-text", "text"),
                ("myna-whisper", "speech")
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_earlier_directory_hides_a_later_one_publishing_the_same_id() {
        let first = scratch("first");
        let second = scratch("second");
        publish(&first, "p", "PROVIDER_ID=myna-whisper\n");
        publish(&second, "q", "PROVIDER_ID=myna-whisper\n");
        let found = scan(&ProviderDirs::new(vec![first.clone(), second.clone()]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].dir, first.join("p"));
        std::fs::remove_dir_all(&first).unwrap();
        std::fs::remove_dir_all(&second).unwrap();
    }
}
