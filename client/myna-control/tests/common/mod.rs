//! Helpers the settings integration tests share.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct TestFiles(pub(crate) PathBuf);

impl TestFiles {
    pub(crate) fn new(label: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/myna-config-tests")
            .join(format!(
                "{}-{}-{}",
                label,
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestFiles {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

pub(crate) fn real_schema_source(files: &TestFiles) -> gio::SettingsSchemaSource {
    let schema_dir = files.0.join("schemas");
    std::fs::create_dir_all(&schema_dir).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../data/glib-2.0/schemas/com.canonical.Myna.Dictation.gschema.xml");
    std::fs::copy(
        source,
        schema_dir.join("com.canonical.Myna.Dictation.gschema.xml"),
    )
    .unwrap();
    assert!(
        std::process::Command::new("glib-compile-schemas")
            .arg(&schema_dir)
            .status()
            .unwrap()
            .success()
    );
    gio::SettingsSchemaSource::from_directory(&schema_dir, None, false).unwrap()
}
