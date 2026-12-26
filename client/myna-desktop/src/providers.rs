//! Providers the daemon starts itself.
//!
//! A packaging with no service manager of its own (a Flatpak: no systemd user
//! units, no snapd) names its providers in a directory of `NAME.provider`
//! files. Each holds `EXEC=`, a shell command line that serves the provider
//! and publishes its `provider.env` under `$MYNA_PROVIDER_DIR`, the directory
//! the daemon searches. The daemon runs each one and starts it again when it
//! exits, as the units' `Restart=on-failure` does. Exit status 78 (the
//! configuration is wrong) is final, as `RestartPreventExitStatus=78` makes it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;

const RESTART_FIRST: Duration = Duration::from_secs(1);
const RESTART_MAX: Duration = Duration::from_secs(30);
/// `EX_CONFIG`: the provider's own refusal to be started again unchanged.
const EXIT_CONFIG: i32 = 78;

/// One provider to run.
#[derive(Debug, PartialEq, Eq)]
pub struct Provider {
    pub name: String,
    pub exec: String,
}

/// The providers named under `dir`, in file name order. A file without an
/// `EXEC=` line names nothing and is skipped with a log line.
pub fn read(dir: &Path) -> Vec<Provider> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        myna_core::info_log!("providers", "cannot read {}", dir.display());
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "provider"))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).ok()?;
            let exec = text
                .lines()
                .find_map(|line| line.strip_prefix("EXEC="))
                .map(str::trim)
                .filter(|exec| !exec.is_empty());
            if exec.is_none() {
                myna_core::info_log!("providers", "{} has no EXEC=; skipped", path.display());
            }
            Some(Provider {
                name,
                exec: exec?.to_owned(),
            })
        })
        .collect()
}

/// Run every provider under `dir` until the daemon exits (a provider's child
/// dies with its task).
pub async fn supervise(dir: PathBuf, publish_in: PathBuf) {
    let tasks: Vec<_> = read(&dir)
        .into_iter()
        .map(|provider| tokio::spawn(keep_running(provider, publish_in.clone())))
        .collect();
    for task in tasks {
        drop(task.await);
    }
}

async fn keep_running(provider: Provider, publish_in: PathBuf) {
    let mut delay = RESTART_FIRST;
    loop {
        myna_core::info_log!("providers", "starting {}", provider.name);
        let status = Command::new("sh")
            .arg("-c")
            .arg(&provider.exec)
            .env("MYNA_PROVIDER_DIR", &publish_in)
            .kill_on_drop(true)
            .status()
            .await;
        match status {
            Ok(status) if status.code() == Some(EXIT_CONFIG) => {
                myna_core::info_log!(
                    "providers",
                    "{} refuses to run as configured",
                    provider.name
                );
                return;
            }
            Ok(status) => myna_core::info_log!("providers", "{} exited ({status})", provider.name),
            Err(e) => myna_core::info_log!("providers", "cannot run {} ({e})", provider.name),
        }
        myna_clock::sleep(delay).await;
        delay = (delay * 2).min(RESTART_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).expect("write");
        }
        dir
    }

    #[test]
    fn reads_the_providers_in_name_order_and_skips_the_rest() {
        let dir = dir_with(&[
            ("b.provider", "# b\nEXEC=serve b --flag\n"),
            ("a.provider", "EXEC=serve a\n"),
            ("empty.provider", "EXEC=\n"),
            ("notes.txt", "EXEC=not me\n"),
        ]);
        assert_eq!(
            read(dir.path()),
            [
                Provider {
                    name: "a".into(),
                    exec: "serve a".into()
                },
                Provider {
                    name: "b".into(),
                    exec: "serve b --flag".into()
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_provider_exiting_78_is_not_started_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ran = dir.path().join("ran");
        keep_running(
            Provider {
                name: "config".into(),
                exec: format!("echo \"$MYNA_PROVIDER_DIR\" >> {}; exit 78", ran.display()),
            },
            PathBuf::from("/published"),
        )
        .await;
        assert_eq!(std::fs::read_to_string(ran).expect("ran"), "/published\n");
    }
}
