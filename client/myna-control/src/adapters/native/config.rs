//! A backend's persistent settings: `$XDG_CONFIG_HOME/myna/backends/<id>.toml`,
//! the file the provider reads when it starts. Keys are those the server
//! accepts (`server/src/myna/server/config.py`); anything else would stop the
//! provider from starting, so it is refused here.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Value};

use crate::domain::{BackendConfiguration, ConfigValue};

/// The keys a backend file may hold.
pub const KEYS: &[&str] = &[
    "model",
    "npu-model",
    "npu-runtime",
    "device",
    "compute-type",
    "streaming",
    "sleep-idle-seconds",
    "stream-cadence-seconds",
    "stream-window-cap-seconds",
    "stream-beam-size",
    "stream-arm-seconds",
    "stream-silence-cut-seconds",
    "stream-force-cut-seconds",
    "stream-partial-cadence-seconds",
    "stream-partial-tail-seconds",
    "batch-condition-on-previous-text",
    "batch-vad-filter",
    "textnorm",
];

/// The directory of backend files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendFiles(PathBuf);

impl BackendFiles {
    pub fn new(dir: PathBuf) -> Self {
        Self(dir)
    }

    /// `$XDG_CONFIG_HOME/myna/backends`, else `~/.config/myna/backends`.
    pub fn from_env() -> Self {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|dir| !dir.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })
            .unwrap_or_else(|| PathBuf::from(".config"));
        Self(base.join("myna").join("backends"))
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.0.join(format!("{id}.toml"))
    }

    /// Whether files can be written here: the directory, or the nearest one
    /// above it that exists, takes writes. A declarative configuration (a
    /// read-only store) does not.
    pub fn writable(&self) -> bool {
        self.0
            .ancestors()
            .find(|dir| dir.exists())
            .is_some_and(access_write)
    }

    /// What `id`'s file holds; a missing file holds nothing.
    pub fn read(&self, id: &str) -> Result<BackendConfiguration, String> {
        let path = self.path(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let document: DocumentMut = text
            .parse()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut configuration = BackendConfiguration::default();
        for (key, item) in document.iter() {
            if let Some(value) = item.as_value().and_then(read_value) {
                configuration.values.insert(key.to_owned(), value);
            }
        }
        Ok(configuration)
    }

    /// Set `settings` in `id`'s file, a null removing its key, and keep
    /// everything else, comments included. Whole or not at all.
    pub fn write(&self, id: &str, settings: &[(String, ConfigValue)]) -> Result<PathBuf, String> {
        let path = self.path(id);
        if let Some(bad) = settings
            .iter()
            .find(|(key, _)| !KEYS.contains(&key.as_str()))
        {
            return Err(format!("{}: no such setting", bad.0));
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!(
                "{} is managed by the system configuration",
                path.display()
            ));
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let mut document: DocumentMut = text
            .parse()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        for (key, value) in settings {
            match write_value(value) {
                Some(value) => match document.get_mut(key) {
                    Some(Item::Value(old)) => {
                        // Keep the comment beside the value being replaced.
                        let decor = old.decor().clone();
                        *old = value;
                        *old.decor_mut() = decor;
                    }
                    _ => {
                        document.insert(key, Item::Value(value));
                    }
                },
                None => {
                    document.remove(key);
                }
            }
        }
        std::fs::create_dir_all(&self.0)
            .map_err(|error| format!("{}: {error}", self.0.display()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, document.to_string())
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(path)
    }
}

fn read_value(value: &Value) -> Option<ConfigValue> {
    match value {
        Value::String(text) => Some(ConfigValue::Text(text.value().clone())),
        Value::Integer(number) => Some(ConfigValue::Integer(*number.value())),
        Value::Float(number) => Some(ConfigValue::Number(*number.value())),
        Value::Boolean(flag) => Some(ConfigValue::Boolean(*flag.value())),
        Value::Datetime(_) | Value::Array(_) | Value::InlineTable(_) => None,
    }
}

fn write_value(value: &ConfigValue) -> Option<Value> {
    match value {
        ConfigValue::Null => None,
        ConfigValue::Boolean(flag) => Some(Value::from(*flag)),
        ConfigValue::Integer(number) => Some(Value::from(*number)),
        ConfigValue::Number(number) => Some(Value::from(*number)),
        ConfigValue::Text(text) => Some(Value::from(text.as_str())),
    }
}

/// Whether a file can be made in `dir`: what the mode bits say is not what
/// a read-only mount or a store enforces.
fn access_write(dir: &Path) -> bool {
    let probe = dir.join(format!(".myna-write-probe-{}", std::process::id()));
    let made = std::fs::File::create(&probe).is_ok();
    if made {
        drop(std::fs::remove_file(&probe));
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-backends-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        dir
    }

    #[test]
    fn a_missing_file_holds_nothing_and_a_write_creates_it() {
        let dir = scratch("create");
        let files = BackendFiles::new(dir.join("backends"));
        assert!(files.read("myna-whisper").unwrap().is_empty());
        assert!(files.writable());
        let path = files
            .write(
                "myna-whisper",
                &[
                    ("model".into(), ConfigValue::Text("small".into())),
                    ("streaming".into(), ConfigValue::Boolean(true)),
                    ("sleep-idle-seconds".into(), ConfigValue::Integer(300)),
                ],
            )
            .unwrap();
        assert_eq!(path, dir.join("backends/myna-whisper.toml"));
        let read = files.read("myna-whisper").unwrap();
        assert_eq!(read.get("model"), Some(&ConfigValue::Text("small".into())));
        assert_eq!(read.get("streaming"), Some(&ConfigValue::Boolean(true)));
        assert_eq!(
            read.get("sleep-idle-seconds"),
            Some(&ConfigValue::Integer(300))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_write_keeps_the_comments_and_a_null_removes_its_key() {
        let dir = scratch("keep");
        let files = BackendFiles::new(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            files.path("p"),
            "# mine\nmodel = \"base\"\ndevice = \"gpu\"\n",
        )
        .unwrap();
        files
            .write(
                "p",
                &[
                    ("model".into(), ConfigValue::Text("small".into())),
                    ("device".into(), ConfigValue::Null),
                ],
            )
            .unwrap();
        let text = std::fs::read_to_string(files.path("p")).unwrap();
        assert_eq!(text, "# mine\nmodel = \"small\"\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_the_server_would_refuse_is_refused_before_anything_is_written() {
        let dir = scratch("refuse");
        let files = BackendFiles::new(dir.clone());
        let error = files
            .write("p", &[("colour".into(), ConfigValue::Text("red".into()))])
            .unwrap_err();
        assert!(error.contains("colour"), "{error}");
        assert!(!dir.exists());
    }

    #[test]
    fn a_file_the_system_manages_is_left_alone() {
        let dir = scratch("managed");
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("store.toml");
        std::fs::write(&store, "model = \"base\"\n").unwrap();
        let files = BackendFiles::new(dir.clone());
        std::os::unix::fs::symlink(&store, files.path("p")).unwrap();
        let error = files
            .write("p", &[("model".into(), ConfigValue::Text("small".into()))])
            .unwrap_err();
        assert!(error.contains("managed"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&store).unwrap(),
            "model = \"base\"\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_an_error_naming_it() {
        let dir = scratch("broken");
        let files = BackendFiles::new(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(files.path("p"), "model = = 1\n").unwrap();
        let error = files.read("p").unwrap_err();
        assert!(error.contains("p.toml"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
