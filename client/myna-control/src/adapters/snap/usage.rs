//! What a snap's services and files cost the machine: cgroup memory and the
//! files snapd keeps.

use std::path::Path;

/// Where systemd keeps the services' cgroups.
pub const CGROUPS: &str = "/sys/fs/cgroup/system.slice";

/// Where snapd keeps the snaps and their components.
pub const SNAP_FILES: &str = "/var/lib/snapd/snaps";

/// Bytes of memory the services of `provider` use now; none when it runs none.
pub fn memory_in_use(provider: &str) -> Option<u64> {
    memory_under(Path::new(CGROUPS), provider)
}

/// Bytes the files of `provider` take; none when it has none.
pub fn disk_in_use(provider: &str) -> Option<u64> {
    disk_under(Path::new(SNAP_FILES), provider)
}

/// Bytes of memory the services of `snap` use now, from their cgroups under
/// `root` (`/sys/fs/cgroup/system.slice`); none when it runs none.
pub fn memory_under(root: &Path, provider: &str) -> Option<u64> {
    let prefix = format!("snap.{provider}.");
    let mut total = None;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(&prefix) {
            continue;
        }
        let read = std::fs::read_to_string(entry.path().join("memory.current"));
        if let Some(bytes) = read.ok().and_then(|s| s.trim().parse::<u64>().ok()) {
            *total.get_or_insert(0) += bytes;
        }
    }
    total
}

/// Bytes the files of `snap` take under `root` (`/var/lib/snapd/snaps`): the
/// snap and its components, the revisions snapd keeps to go back to included.
/// Read from disk, since snapd says the current component of every revision.
/// None when it has none.
pub fn disk_under(root: &Path, provider: &str) -> Option<u64> {
    let (revisions, components) = (format!("{provider}_"), format!("{provider}+"));
    let mut total = None;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&revisions) && !name.starts_with(&components) {
            continue;
        }
        if let Ok(file) = entry.metadata() {
            *total.get_or_insert(0) += file.len();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kept revision of the snap and of its components counts, and only
    /// its own.
    #[test]
    fn disk_sums_the_snaps_files() {
        let root = std::env::temp_dir().join(format!("snap-disk-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (file, size) in [
            ("myna-whisper_7.snap", 10),
            ("myna-whisper_8.snap", 20),
            ("myna-whisper+model-base_3.comp", 300),
            ("myna-whisperx_1.snap", 4000),
            ("myna_8.snap", 4000),
        ] {
            std::fs::write(root.join(file), vec![0; size]).unwrap();
        }
        assert_eq!(disk_under(&root, "myna-whisper"), Some(330));
        assert_eq!(disk_under(&root, "myna-parakeet"), None);
        drop(std::fs::remove_dir_all(&root));
    }

    /// Memory sums every service and scope of the snap, and only its own.
    #[test]
    fn memory_sums_the_snaps_cgroups() {
        let root = std::env::temp_dir().join(format!("snap-memory-{}", std::process::id()));
        for (dir, bytes) in [
            ("snap.myna-whisper.server.service", "100"),
            ("snap.myna-whisper.server-abc.scope", "20"),
            ("snap.myna-whisperx.server.service", "999"),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("memory.current"), bytes).unwrap();
        }
        assert_eq!(memory_under(&root, "myna-whisper"), Some(120));
        assert_eq!(memory_under(&root, "myna-parakeet"), None);
        drop(std::fs::remove_dir_all(&root));
    }
}
