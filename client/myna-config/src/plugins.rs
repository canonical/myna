//! What the Plugins page lists and in which order, GTK-free: every plugin
//! sits in a category, the speech models and the voices in ones of
//! Settings' own and the rest in the one their catalog entry declares.

use crate::addons;

/// The heading over the speech models, in English; translated through the
/// template.
pub const SPEECH_MODELS: &str = "Speech Models";

/// The heading over the voices that read aloud, Settings' own as well.
pub const VOICES: &str = "Voices";

/// The category's heading as shown.
pub fn title(category: &str) -> String {
    match category {
        SPEECH_MODELS => gettextrs::gettext("Speech Models"),
        VOICES => gettextrs::gettext("Voices"),
        _ => gettextrs::gettext(category),
    }
}

/// The category of the plugin that gives step `task`.
pub fn category_of_task(task: &str) -> Option<&'static str> {
    let owner = addons::catalog()
        .iter()
        .find(|addon| addon.tasks.iter().any(|t| t.task == task))?;
    Some(owner.category.as_str())
}

/// `entries` grouped by category: `first` leading, then the speech models,
/// then the rest in the order each kind first appears.
pub fn grouped<T>(entries: Vec<(String, T)>, first: Option<&str>) -> Vec<(String, Vec<T>)> {
    let mut groups: Vec<(String, Vec<T>)> = Vec::new();
    for (category, entry) in entries {
        match groups.iter_mut().find(|(name, _)| *name == category) {
            Some((_, members)) => members.push(entry),
            None => groups.push((category, vec![entry])),
        }
    }
    let rank = |name: &str| {
        if Some(name) == first {
            0
        } else if name == SPEECH_MODELS {
            1
        } else {
            2
        }
    };
    groups.sort_by_key(|(name, _)| rank(name));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<T>(groups: &[(String, Vec<T>)]) -> Vec<&str> {
        groups.iter().map(|(name, _)| name.as_str()).collect()
    }

    fn sample() -> Vec<(String, u8)> {
        let entry = |category: &str, n| (category.to_owned(), n);
        vec![
            entry("Text plugins", 1),
            entry(SPEECH_MODELS, 2),
            entry("Sound plugins", 3),
            entry("Text plugins", 4),
        ]
    }

    #[test]
    fn speech_models_lead_and_kinds_keep_their_order_of_appearance() {
        let groups = grouped(sample(), None);
        assert_eq!(
            names(&groups),
            [SPEECH_MODELS, "Text plugins", "Sound plugins"]
        );
        assert_eq!(groups[1].1, [1, 4]);
    }

    #[test]
    fn the_category_asked_for_comes_first() {
        let groups = grouped(sample(), Some("Sound plugins"));
        assert_eq!(
            names(&groups),
            ["Sound plugins", SPEECH_MODELS, "Text plugins"]
        );
    }

    #[test]
    fn a_new_kind_in_the_data_needs_no_code() {
        let groups = grouped(vec![("Brand new".to_owned(), 0)], Some("Brand new"));
        assert_eq!(names(&groups), ["Brand new"]);
    }

    #[test]
    fn a_step_belongs_to_the_category_its_plugin_declares() {
        assert_eq!(category_of_task("text.cleanup"), Some("Text plugins"));
        assert_eq!(category_of_task("text.translate"), Some("Text plugins"));
        assert_eq!(category_of_task("nonsense"), None);
    }
}
