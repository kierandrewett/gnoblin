//! The site of a failed call, `Class#id.member`: the one place the Rust side builds it and compares a site with another.
//!
//! A failure names the object and the member of the call that failed: `Client#7.x`, or `Class.member` for a call with no object or an
//! object with no `id` (`InputContext.new`). The call site knows the class and the member, and reads the id only after the call failed;
//! [`crate::object::client::Object::at`] does that for the typed Rust API. A library may name a site of its own (`Camera2D#3.zoom`, the lead of
//! its words in a library built before it reported it as data), in the spelling of the script it was written for: [`same`] tells
//! whether that site is the call's, so the words do not name it twice. The script runtimes keep the same rules in their own language,
//! once each: `at` and `raise` of `object_base.js`, `_target` and `_named` of `_base.py` (`gnoblin-sdkgen`'s `runtime/`).

/// The site of a call of `member` of `class`: `Class#id.member` for an object whose `id` reads as `id`, `Class.member` otherwise.
pub fn target(class: &str, id: Option<&str>, member: &str) -> String {
    match id {
        Some(id) => format!("{class}#{id}.{member}"),
        None => format!("{class}.{member}"),
    }
}

/// Whether `lead` names the site `target`, letter case, `_` and a trailing `()` aside: a library may spell the member as the script it
/// was written for does (`gnoblin.requestTransition()` names `Gnoblin.request_transition`).
pub fn same(lead: &str, target: &str) -> bool {
    let key = |text: &str| {
        text.strip_suffix("()")
            .unwrap_or(text)
            .chars()
            .filter(|c| *c != '_')
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>()
    };
    key(lead) == key(target)
}

/// `words` without a lead (`lead: `) that names `target`: the words of a library that put the site first in its own text.
pub(crate) fn unlead<'a>(words: &'a str, target: &str) -> &'a str {
    match words.split_once(": ") {
        Some((lead, rest)) if same(lead, target) => rest,
        _ => words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_names_the_object_by_its_id_when_it_has_one() {
        assert_eq!(target("Client", Some("7"), "x"), "Client#7.x");
        assert_eq!(target("InputContext", None, "new"), "InputContext.new");
    }

    #[test]
    fn a_site_is_the_same_in_another_spelling_and_another_is_not() {
        assert!(same("gnoblin.requestTransition", "Gnoblin.request_transition"));
        assert!(same("Client#3.raise()", "Client#3.raise"));
        assert!(!same("Workspace#2.layout", "Gnoblin.request_transition"));
        assert_eq!(
            unlead("Client#3.raise(): the client is gone", "Client#3.raise"),
            "the client is gone"
        );
        assert_eq!(
            unlead("must be above 0: it is 0", "Camera2D#1.zoom"),
            "must be above 0: it is 0"
        );
    }
}
