//! Providers the daemon starts itself.
//!
//! A packaging with no service manager of its own (a Flatpak: no systemd user
//! units, no snapd) names its providers in a directory of `NAME.provider`
//! files. Each holds `EXEC=`, a shell command line that serves the provider
//! and publishes its `provider.env` under `$MYNA_PROVIDER_DIR`, the directory
//! the daemon searches. The daemon runs each one and starts it again when it
//! exits, as the units' `Restart=on-failure` does. Exit status 78 (the
//! configuration is wrong) is final, as `RestartPreventExitStatus=78` makes it.
//!
//! The files sit in `DIR` itself or one level down, where an extension
//! mounted at `DIR/NAME` puts its own; `$MYNA_ENGINE_DIR` is the directory
//! of the file the command came from.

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
    /// The directory of the `.provider` file.
    pub dir: PathBuf,
}

/// Where a packaging's providers publish: the app's own runtime directory in
/// a Flatpak, which every instance of the app shares, else a directory of the
/// daemon's own.
pub fn published_dir(runtime: &Path, flatpak_id: Option<&str>) -> PathBuf {
    match flatpak_id.filter(|id| !id.is_empty()) {
        Some(id) => runtime.join("app").join(id).join("providers"),
        None => runtime.join("myna-spawned"),
    }
}

/// The providers named under `dir` and one level below it, in path order. A
/// file without an `EXEC=` line names nothing and is skipped with a log line.
pub fn read(dir: &Path) -> Vec<Provider> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        myna_core::info_log!("providers", "cannot read {}", dir.display());
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if path.is_dir() {
            files.extend(provider_files(&path));
        } else if is_provider(&path) {
            files.push(path);
        }
    }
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
                dir: path.parent()?.to_path_buf(),
            })
        })
        .collect()
}

fn is_provider(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "provider")
}

fn provider_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_provider(path))
        .collect()
}

/// The speech providers to load at start: those a setup names (`named`), else
/// the only one there is, which a press then takes. With several and none
/// named a press picks none (it is ambiguous), so none is loaded: the engine
/// loads when a model is chosen. Every engine resident would hold the memory
/// of them all for one in use.
pub fn warm_set(providers: &[Provider], named: &[String]) -> Vec<String> {
    let mut speech: Vec<&str> = providers
        .iter()
        .map(|provider| provider.name.as_str())
        .filter(|name| myna_core::language::ModelFamily::from_id(name).is_some())
        .collect();
    speech.sort_unstable();
    let wanted: Vec<String> = speech
        .iter()
        .filter(|name| named.iter().any(|n| n == **name))
        .map(|name| (*name).to_owned())
        .collect();
    if wanted.is_empty() {
        match speech[..] {
            [only] => vec![only.to_owned()],
            _ => Vec::new(),
        }
    } else {
        wanted
    }
}

/// Run every provider under `dirs` until the daemon exits (a provider's child
/// dies with its task). The speech engines in `warm_set` load their model at
/// start (`MYNA_PRELOAD=1`), the others when a session first asks.
pub async fn supervise(dirs: Vec<PathBuf>, publish_in: PathBuf, named: Vec<String>) {
    let providers: Vec<Provider> = dirs.iter().flat_map(|dir| read(dir)).collect();
    let warm = warm_set(&providers, &named);
    let tasks: Vec<_> = providers
        .into_iter()
        .map(|provider| {
            let preload = warm.contains(&provider.name);
            tokio::spawn(keep_running(
                provider,
                publish_in.clone(),
                RESTART_FIRST,
                preload,
            ))
        })
        .collect();
    for task in tasks {
        drop(task.await);
    }
}

async fn keep_running(
    provider: Provider,
    publish_in: PathBuf,
    first_delay: Duration,
    preload: bool,
) {
    let mut delay = first_delay;
    loop {
        myna_core::info_log!("providers", "starting {}", provider.name);
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(&provider.exec)
            .env("MYNA_PROVIDER_DIR", &publish_in)
            .env("MYNA_ENGINE_DIR", &provider.dir)
            .kill_on_drop(true);
        if preload {
            command.env("MYNA_PRELOAD", "1");
        }
        let status = command.status().await;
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
    fn reads_the_providers_in_path_order_and_skips_the_rest() {
        let dir = dir_with(&[
            ("b.provider", "# b\nEXEC=serve b --flag\n"),
            ("a.provider", "EXEC=serve a\n"),
            ("empty.provider", "EXEC=\n"),
            ("notes.txt", "EXEC=not me\n"),
        ]);
        let named = |name: &str, exec: &str| Provider {
            name: name.into(),
            exec: exec.into(),
            dir: dir.path().to_path_buf(),
        };
        assert_eq!(
            read(dir.path()),
            [named("a", "serve a"), named("b", "serve b --flag")]
        );
    }

    #[test]
    fn an_extension_mounted_one_level_down_is_found_with_its_own_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let engine = dir.path().join("parakeet");
        std::fs::create_dir(&engine).expect("mkdir");
        std::fs::write(engine.join("myna-parakeet.provider"), "EXEC=serve\n").expect("write");
        std::fs::create_dir(dir.path().join("empty")).expect("mkdir");
        assert_eq!(
            read(dir.path()),
            [Provider {
                name: "myna-parakeet".into(),
                exec: "serve".into(),
                dir: engine
            }]
        );
    }

    #[test]
    fn providers_publish_in_the_apps_runtime_directory_inside_a_flatpak() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            published_dir(runtime, Some("com.canonical.Myna")),
            Path::new("/run/user/1000/app/com.canonical.Myna/providers")
        );
        assert_eq!(
            published_dir(runtime, None),
            Path::new("/run/user/1000/myna-spawned")
        );
        assert_eq!(
            published_dir(runtime, Some("")),
            published_dir(runtime, None)
        );
    }

    #[tokio::test]
    async fn a_provider_exiting_78_is_not_started_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ran = dir.path().join("ran");
        keep_running(
            Provider {
                name: "config".into(),
                exec: format!(
                    "echo \"$MYNA_PROVIDER_DIR $MYNA_ENGINE_DIR\" >> {}; exit 78",
                    ran.display()
                ),
                dir: PathBuf::from("/engine"),
            },
            PathBuf::from("/published"),
            Duration::ZERO,
            false,
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(ran).expect("ran"),
            "/published /engine\n"
        );
    }

    #[tokio::test]
    async fn a_provider_that_fails_is_started_again_until_it_refuses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runs = dir.path().join("runs");
        let exec = format!(
            "echo x >> {r}; [ $(wc -l < {r}) -ge 3 ] && exit 78; exit 1",
            r = runs.display()
        );
        keep_running(
            Provider {
                name: "p".into(),
                exec,
                dir: dir.path().to_path_buf(),
            },
            dir.path().to_path_buf(),
            Duration::from_millis(5),
            false,
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(runs).expect("runs").lines().count(),
            3
        );
    }

    #[tokio::test]
    async fn supervise_runs_every_provider_it_finds_and_ends_with_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("engine");
        std::fs::create_dir(&nested).expect("mkdir");
        let write = |at: &Path, name: &str| {
            let exec = format!(
                "EXEC=echo \"$MYNA_PROVIDER_DIR\" > {}/{name}; exit 78\n",
                out.path().display()
            );
            std::fs::write(at.join(format!("{name}.provider")), exec).expect("write");
        };
        write(dir.path(), "top");
        write(&nested, "below");
        supervise(
            vec![dir.path().to_path_buf()],
            PathBuf::from("/pub"),
            Vec::new(),
        )
        .await;
        for name in ["top", "below"] {
            assert_eq!(
                std::fs::read_to_string(out.path().join(name)).expect(name),
                "/pub\n"
            );
        }
    }

    /// The app's own providers sit apart from its extension points, whose
    /// directory the engines mount over: both are run.
    #[tokio::test]
    async fn providers_in_two_directories_all_run() {
        let (apps, engines, out) = (
            tempfile::tempdir().expect("dir"),
            tempfile::tempdir().expect("dir"),
            tempfile::tempdir().expect("dir"),
        );
        for (at, name) in [(&apps, "hud"), (&engines, "engine")] {
            let exec = format!("EXEC=echo ran > {}/{name}; exit 78\n", out.path().display());
            std::fs::write(at.path().join(format!("{name}.provider")), exec).expect("write");
        }
        supervise(
            vec![apps.path().to_path_buf(), engines.path().to_path_buf()],
            PathBuf::from("/pub"),
            Vec::new(),
        )
        .await;
        for name in ["hud", "engine"] {
            assert!(out.path().join(name).exists(), "{name} ran");
        }
    }

    #[tokio::test]
    async fn a_missing_directory_has_nothing_to_run() {
        supervise(
            vec![PathBuf::from("/nonexistent/providers")],
            PathBuf::from("/pub"),
            Vec::new(),
        )
        .await;
        assert_eq!(read(Path::new("/nonexistent/providers")).len(), 0);
    }

    fn provider(name: &str) -> Provider {
        Provider {
            name: name.into(),
            exec: "serve".into(),
            dir: PathBuf::from("/engine"),
        }
    }

    #[test]
    fn with_no_setup_naming_a_model_only_a_lone_engine_loads_at_start() {
        let all = [
            provider("myna-whisper"),
            provider("myna-hud-host"),
            provider("myna-parakeet"),
        ];
        let none = Vec::<String>::new();
        assert_eq!(warm_set(&all, &[]), none, "two engines: a press picks none");
        assert_eq!(warm_set(&all, &["myna-gone".to_owned()]), none);
        let lone = [provider("myna-hud-host"), provider("myna-whisper")];
        assert_eq!(warm_set(&lone, &[]), ["myna-whisper"]);
    }

    #[test]
    fn the_engines_setups_name_load_at_start_and_no_others() {
        let all = [provider("myna-parakeet"), provider("myna-whisper")];
        assert_eq!(
            warm_set(&all, &["myna-whisper".to_owned()]),
            ["myna-whisper"]
        );
        let both = ["myna-whisper".to_owned(), "myna-parakeet".to_owned()];
        assert_eq!(warm_set(&all, &both), ["myna-parakeet", "myna-whisper"]);
        assert_eq!(
            warm_set(&[provider("myna-hud-host")], &[]),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn only_a_provider_in_the_warm_set_is_told_to_preload() {
        let (dir, out) = (
            tempfile::tempdir().expect("dir"),
            tempfile::tempdir().expect("dir"),
        );
        for name in ["myna-parakeet", "myna-whisper"] {
            let exec = format!(
                "EXEC=echo \"preload=${{MYNA_PRELOAD:-no}}\" > {}/{name}; exit 78\n",
                out.path().display()
            );
            std::fs::write(dir.path().join(format!("{name}.provider")), exec).expect("write");
        }
        supervise(
            vec![dir.path().to_path_buf()],
            PathBuf::from("/pub"),
            vec!["myna-parakeet".to_owned()],
        )
        .await;
        let said = |name: &str| std::fs::read_to_string(out.path().join(name)).expect(name);
        assert_eq!(said("myna-parakeet"), "preload=1\n");
        assert_eq!(said("myna-whisper"), "preload=no\n");
    }
}
