//! "john at example dot com" as an email address, and "example dot com" as
//! a web address. Only a known ending makes an address: a short list for a
//! spoken "dot", any real one in a mailbox's domain the speech model itself
//! wrote with its dots.

use super::{joined, splice, tokens, Change, Tok};

const ENDINGS: [&str; 14] = [
    "com", "org", "net", "io", "uk", "de", "fr", "es", "ai", "dev", "app", "edu", "gov", "co",
];

/// Every top-level domain, from IANA's tlds-alpha-by-domain.txt, version
/// 2026120100. Too many are words ("in", "am") to trust after a spoken dot.
const REAL_ENDINGS: &str = include_str!("tlds.txt");

/// Real endings that after "at" more likely end a file's name: "at main.rs".
const FILE_ENDINGS: [&str; 7] = ["md", "mov", "pl", "py", "rs", "sh", "zip"];

/// Words before "at" that are not a mailbox: "look at google dot com".
const NOT_A_NAME: &[&str] = &[
    "a",
    "again",
    "am",
    "and",
    "are",
    "at",
    "available",
    "be",
    "browse",
    "check",
    "details",
    "find",
    "found",
    "go",
    "here",
    "him",
    "her",
    "i'm",
    "info",
    "information",
    "is",
    "it",
    "listed",
    "live",
    "look",
    "looking",
    "me",
    "more",
    "now",
    "online",
    "or",
    "order",
    "out",
    "page",
    "read",
    "register",
    "search",
    "see",
    "shop",
    "sign",
    "site",
    "stay",
    "store",
    "that",
    "them",
    "there",
    "this",
    "up",
    "us",
    "visit",
    "was",
    "we",
    "we're",
    "website",
    "work",
    "working",
    "works",
    "you",
];

/// Words before "dot com" that name no site: "the dot com boom".
const NOT_A_SITE: &[&str] = &[
    "a", "an", "and", "every", "of", "one", "polka", "that", "the", "this",
];

fn label(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether `word` is a domain a speech model already wrote: "example.com".
fn written(word: &str) -> bool {
    let labels: Vec<&str> = word.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|l| label(l))
        && labels.last().is_some_and(|last| ENDINGS.contains(last))
}

/// `label (dot label)*` from token `at`: the labels and the tokens taken.
fn dotted(toks: &[Tok<'_>], at: usize) -> Option<(Vec<String>, usize)> {
    let word = &toks.get(at)?.key;
    if !label(word) && !written(word) {
        return None;
    }
    let mut labels = vec![word.clone()];
    let mut end = at + 1;
    while let Some([sep, next]) = toks.get(end..end + 2) {
        if sep.key != "dot" || !joined(toks, end - 1) || !joined(toks, end) || !label(&next.key) {
            break;
        }
        labels.push(next.key.clone());
        end += 2;
    }
    Some((labels, end - at))
}

/// The domain at `at`, ending in a known ending.
fn domain(toks: &[Tok<'_>], at: usize) -> Option<(String, usize)> {
    let (labels, len) = dotted(toks, at)?;
    let joined_up = labels.join(".");
    written(&joined_up).then_some((joined_up, len))
}

/// A domain with any real ending, written as one word by the speech model.
/// What comes before the ending must read as a name, unlike "3.am".
fn written_mail_domain(toks: &[Tok<'_>], at: usize) -> Option<(String, usize)> {
    let word = &toks.get(at)?.key;
    let (rest, ending) = word.rsplit_once('.')?;
    let name = rest.rsplit('.').next()?;
    let real = rest.split('.').all(label)
        && name.len() > 1
        && name.contains(|c: char| c.is_ascii_alphabetic())
        && !FILE_ENDINGS.contains(&ending)
        && REAL_ENDINGS.lines().any(|known| known == ending);
    real.then(|| (word.clone(), 1))
}

fn email(toks: &[Tok<'_>], at: usize) -> Option<Change> {
    let (name, len) = dotted(toks, at)?;
    let sign = at + len;
    if toks.get(sign)?.key != "at" || !joined(toks, sign - 1) || !joined(toks, sign) {
        return None;
    }
    if NOT_A_NAME.contains(&name.last()?.as_str()) {
        return None;
    }
    let (host, rest) = domain(toks, sign + 1).or_else(|| written_mail_domain(toks, sign + 1))?;
    Some(Change {
        from: at,
        len: len + 1 + rest,
        word: format!("{}@{host}", name.join(".")),
    })
}

fn web(toks: &[Tok<'_>], at: usize) -> Option<Change> {
    let (mut host, mut len) = domain(toks, at)?;
    // A single token was already written as an address: leave it.
    let mut spoken = len > 1;
    if NOT_A_SITE.contains(&host.split('.').next()?) {
        return None;
    }
    while let Some([sep, next]) = toks.get(at + len..at + len + 2) {
        if sep.key != "slash"
            || !joined(toks, at + len - 1)
            || !joined(toks, at + len)
            || !label(&next.key)
        {
            break;
        }
        host = format!("{host}/{}", next.key);
        len += 2;
        spoken = true;
    }
    spoken.then_some(Change {
        from: at,
        len,
        word: host,
    })
}

pub(super) fn apply(text: &str) -> String {
    let toks = tokens(text);
    let mut changes = Vec::new();
    let mut at = 0;
    while at < toks.len() {
        match email(&toks, at).or_else(|| web(&toks, at)) {
            Some(change) => {
                at += change.len;
                changes.push(change);
            }
            None => at += 1,
        }
    }
    splice(text, &toks, changes)
}

#[cfg(test)]
mod tests {
    use super::apply;

    #[test]
    fn spoken_addresses_are_written_out() {
        for (said, typed) in [
            (
                "Write to john at example dot com.",
                "Write to john@example.com.",
            ),
            (
                "Mail John dot Smith at Example dot co dot uk, please.",
                "Mail john.smith@example.co.uk, please.",
            ),
            (
                "Mail jane at example.com today",
                "Mail jane@example.com today",
            ),
            (
                "Go ahead and write to Charles at example.com.",
                "Go ahead and write to charles@example.com.",
            ),
            (
                "Go ahead and write to Charles at turner.earth.",
                "Go ahead and write to charles@turner.earth.",
            ),
            ("Look at google dot com.", "Look at google.com."),
            (
                "Go to www dot ubuntu dot com slash download",
                "Go to www.ubuntu.com/download",
            ),
            ("It is on github dot io", "It is on github.io"),
        ] {
            assert_eq!(apply(said), typed, "{said}");
        }
    }

    #[test]
    fn talk_of_places_and_dots_is_left_alone() {
        for said in [
            "Meet me at the station.",
            "He was a child of the dot com boom.",
            "Connect the dot to the line.",
            "Look at example.com now.",
            "Meet at noon. Com is short for commercial.",
            "We are at dot, com is next.",
            "A polka dot dress at home.",
            "He pointed at the dot in the corner.",
            "The bug is in the parser at main.rs today.",
            "Open the notes at README.md now.",
            "We met at 3.am sharp.",
        ] {
            assert_eq!(apply(said), said);
        }
    }
}
