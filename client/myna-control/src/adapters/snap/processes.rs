//! Which live processes are Myna's, for a snap: they run out of
//! `/snap/<name>/`.

use std::path::Path;

use crate::machine::{ProcessMemory, heaviest_process};

/// The heaviest live process running out of `/snap/<snap>/`.
///
/// Heaviest, not first: a refresh spawns short-lived `snap run <app> …`
/// children out of the same tree, and the resident server outweighs them by
/// three orders of magnitude.
pub fn provider_process(snap: &str) -> Option<ProcessMemory> {
    let needle = format!("/snap/{snap}/");
    heaviest_process(Path::new("/proc"), |cmdline| cmdline.contains(&needle))
}

/// The dictation daemon. By program, as the HUD running out of the same snap
/// outweighs it.
pub fn daemon_process() -> Option<ProcessMemory> {
    daemon_process_in(Path::new("/proc"))
}

fn daemon_process_in(proc: &Path) -> Option<ProcessMemory> {
    heaviest_process(proc, |cmdline| {
        let program = cmdline.split('\0').next().unwrap_or_default();
        program.starts_with("/snap/myna/") && program.ends_with("/bin/myna-desktop")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_is_not_the_heavier_hud_beside_it() {
        let proc = std::env::temp_dir().join(format!("myna-proc-{}", std::process::id()));
        for (pid, program, kb) in [
            (100, "/snap/myna/x1/bin/myna-hud", 51_000),
            (101, "/snap/myna/x1/bin/myna-desktop", 19_000),
            (102, "/snap/myna/x1/bin/myna-captions", 90_000),
        ] {
            let dir = proc.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let cmdline = format!("{program}\0--backend-dir\0/var/snap/myna/x1/backend\0");
            std::fs::write(dir.join("cmdline"), cmdline).unwrap();
            let status = format!("VmHWM:\t{kb} kB\nVmRSS:\t{} kB\n", kb / 2);
            std::fs::write(dir.join("status"), status).unwrap();
        }
        let found = daemon_process_in(&proc);
        std::fs::remove_dir_all(&proc).unwrap();
        assert_eq!(
            found,
            Some(ProcessMemory {
                pid: 101,
                resident: 9_500 * 1024,
                peak: 19_000 * 1024,
            })
        );
    }
}
