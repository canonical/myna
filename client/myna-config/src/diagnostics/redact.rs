const PLACEHOLDER_REDACTED: &str = "[redacted]";

/// Substrings that mark a `--flag=value` (or `flag=value`) pair as carrying a
/// secret whose value must be scrubbed.
const SENSITIVE_KEY_SUBSTRINGS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "auth",
    "credential",
    "cookie",
    "api-key",
    "apikey",
];


/// Redact a value from outside this crate: write the user's home as `~`,
/// their login name in a path as `[user]`, and scrub `key=value` pairs whose
/// key looks sensitive. Everything else
/// stays, since an error is useless without its words; no source that
/// reaches here carries dictated text.
pub fn redact_text(value: &str) -> String {
    let scrubbed = scrub_secret_assignments(value);
    scrub_paths(&scrubbed)
}

/// The user's login name where it is a path component (`/media/alice/usb`)
/// becomes `[user]`. Run after [`scrub_home`], which keeps the home's own
/// `~`.
pub(super) fn scrub_user(value: &str, user: &str) -> String {
    if user.is_empty() {
        return value.to_owned();
    }
    let component = format!("/{user}");
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0;
    while let Some(relative) = value.get(cursor..).and_then(|rest| rest.find(&component)) {
        let start = cursor + relative;
        let end = start + component.len();
        out.push_str(value.get(cursor..start).unwrap_or_default());
        let after = value.get(end..).and_then(|s| s.chars().next());
        if after.is_some_and(is_name_char) {
            out.push_str(&component);
        } else {
            out.push_str("/[user]");
        }
        cursor = end;
    }
    out.push_str(value.get(cursor..).unwrap_or_default());
    out
}

/// Keep every path, since `/sys/bus/usb/devices` is the diagnosis, but write
/// the user's home directory as `~` and their login name as `[user]`.
fn scrub_paths(value: &str) -> String {
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static USER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let homeless = scrub_home(
        value,
        HOME.get_or_init(|| gio::glib::home_dir().to_string_lossy().into_owned()),
    );
    scrub_user(
        &homeless,
        USER.get_or_init(|| gio::glib::user_name().to_string_lossy().into_owned()),
    )
}

pub(super) fn scrub_home(value: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0;
    while let Some(relative) = value.get(cursor..).and_then(|rest| rest.find(home)) {
        let start = cursor + relative;
        let end = start + home.len();
        let before = value.get(..start).and_then(|s| s.chars().next_back());
        let after = value.get(end..).and_then(|s| s.chars().next());
        out.push_str(value.get(cursor..start).unwrap_or_default());
        let inside_a_longer_path =
            before.is_some_and(|character| is_name_char(character) || character == '/');
        if inside_a_longer_path || after.is_some_and(is_name_char) {
            out.push_str(home);
        } else {
            out.push('~');
        }
        cursor = end;
    }
    out.push_str(value.get(cursor..).unwrap_or_default());
    out
}

fn is_name_char(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '-' | '.')
}

fn scrub_secret_assignments(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for token in value.split_inclusive(char::is_whitespace) {
        let (word, trailing) = split_trailing_whitespace(token);
        if let Some(eq) = word.find('=') {
            let (key, rest) = word.split_at(eq);
            let key_lower = key.trim_start_matches('-').to_ascii_lowercase();
            if SENSITIVE_KEY_SUBSTRINGS
                .iter()
                .any(|needle| key_lower.contains(needle))
            {
                out.push_str(key);
                out.push('=');
                out.push_str(PLACEHOLDER_REDACTED);
                out.push_str(trailing);
                // Skip the value; move on.
                let _ = rest;
                continue;
            }
        }
        out.push_str(token);
    }
    out
}

fn split_trailing_whitespace(token: &str) -> (&str, &str) {
    let trimmed = token.trim_end_matches(|c: char| c.is_whitespace());
    (trimmed, token.get(trimmed.len()..).unwrap_or_default())
}

