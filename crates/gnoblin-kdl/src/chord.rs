//! Key chords in node names and key arguments, put in one written form before the merge.
//!
//! There is no grammar here. A chord is read by the one parser the matcher uses (`gnoblin_input::chord`), so a chord
//! written in `config.kdl` is the chord `bind` takes: the same modifier words, the same refusals, the same canonical order.
//! This module only decides *which* text is a chord, and writes the parsed chord back in the plus form.
//!
//! A text is a chord when it has a `+` and every word before the last `+` is a modifier word (the matcher's, and the
//! common names it refuses, so that `Mod4+Q` is refused with a reason instead of being left alone). A key with no modifier
//! is a chord only when it is written with the `(chord)` type annotation: `(chord)"Print"`.
//!
//! The key name is kept as it is written. The matcher resolves key names through the XKB keysym table, which is
//! case-sensitive (`q` and `Q` are two keys) and which the configuration crates do not link, so this module accepts any
//! name made of letters, digits and underscores and leaves it alone. A name no key has is found where it is resolved.

use gnoblin_input::chord::{Chord, ChordKind, Key, Keysyms, ParseError, Symbol};
use gnoblin_input::{Keysym, Modifiers};

/// The words that make a `+`-joined text a chord: the matcher's modifiers, and the names it refuses with a reason.
const MODIFIER_WORDS: &[&str] = &[
    "shift", "shft", "control", "ctrl", "ctl", "primary", "alt", "mod1", "meta", "super", "hyper", "mod2", "mod3",
    "mod4", "mod5", "logo", "win", "windows", "cmd", "command", "option",
];

/// The modifiers in the order the matcher writes them.
const WRITTEN_ORDER: [(Modifiers, &str); 6] = [
    (Modifiers::SHIFT, "Shift"),
    (Modifiers::CONTROL, "Control"),
    (Modifiers::ALT, "Alt"),
    (Modifiers::META, "Meta"),
    (Modifiers::SUPER, "Super"),
    (Modifiers::HYPER, "Hyper"),
];

/// Every printable name is a key, because the table that knows which names are keys is the compositor's.
struct AnyKeyName;

impl Keysyms for AnyKeyName {
    fn resolve(&self, name: &str) -> Option<Symbol> {
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_');
        valid.then(|| Symbol::new(Keysym::new(0), name))
    }
}

/// The modifier words and the key of a `+`-joined text, when it has the shape of a chord.
fn split(text: &str) -> Option<(&str, &str)> {
    // `Super++` is Super and the plus key.
    let (modifiers, key) = match text.strip_suffix("++") {
        Some(head) => (head, "+"),
        None => text.rsplit_once('+')?,
    };
    (!modifiers.is_empty() && !key.is_empty()).then_some((modifiers, key))
}

/// Whether `text` has the shape of a chord without a type annotation: modifier words joined by `+`, and a key, or no key at
/// all (`Super+` is a chord that lost its key, and is asked about so the mistake is found here).
#[must_use]
pub fn looks_like_chord(text: &str) -> bool {
    let all_modifiers = |words: &str| {
        words
            .split('+')
            .all(|word| MODIFIER_WORDS.contains(&word.to_ascii_lowercase().as_str()))
    };
    match split(text) {
        Some((modifiers, _)) => all_modifiers(modifiers),
        None => text
            .strip_suffix('+')
            .is_some_and(|modifiers| !modifiers.is_empty() && all_modifiers(modifiers)),
    }
}

/// The canonical text of a chord.
///
/// The caller decides what is asked about: a text written `(chord)"..."`, where a single key is a chord too and anything that
/// does not parse is an error, or a text that has the shape of a chord ([`looks_like_chord`]).
///
/// # Errors
///
/// The matcher's reason for text it refuses, with the form to write instead in the plus form a name here is read in.
pub fn canonical(text: &str) -> Result<String, String> {
    // A key named `Button…` is a pointer button, with or without modifiers: the matcher refuses a bare `Button1`.
    let key = text
        .strip_suffix("++")
        .map_or_else(|| text.rsplit('+').next().unwrap_or(text), |_| "+");
    let kind = if key.starts_with("Button") {
        ChordKind::Pointer
    } else {
        ChordKind::Key
    };
    // The matcher reads the plus sign as `plus`, so the plus form is parsed as written and `Super++` needs no special case.
    let chord = Chord::parse(text, kind, &AnyKeyName).map_err(|error| refusal(text, kind, &error))?;
    Ok(write(&chord))
}

/// The modifier a word of a `+`-joined chord means, as the matcher writes it: the matcher's names and aliases, and the names
/// it refuses that mean one key on every keyboard (`Cmd`, `Command`, `Option`, `Win`, `Windows`, `Logo`, `Mod4`).
fn plus_name(word: &str) -> Option<&'static str> {
    Some(match word.to_ascii_lowercase().as_str() {
        "shift" | "shft" => "Shift",
        "control" | "ctrl" | "ctl" | "primary" => "Control",
        "alt" | "mod1" | "option" => "Alt",
        "meta" => "Meta",
        "super" | "win" | "windows" | "logo" | "cmd" | "command" | "mod4" => "Super",
        "hyper" => "Hyper",
        _ => return None,
    })
}

/// The message for a chord the matcher refuses, with the form to write in the plus form that a node name or key of
/// `config.kdl` is read in. The matcher's own message suggests its angle-bracket form (`<Super>q`), which is no chord here,
/// so a refusal never repeats it: a text whose words are joined by spaces or dashes, as the matcher also reads them, is
/// answered with the same words joined by `+`. A key written `-` is answered with the name the matcher reads the minus key
/// by, `minus`, as it reads the plus key by `plus`.
fn refusal(text: &str, kind: ChordKind, error: &ParseError) -> String {
    let joined = if text.contains('+') {
        text.to_owned()
    } else if text.contains(' ') {
        text.split_whitespace().collect::<Vec<_>>().join("+")
    } else {
        // `ctrl--` is Control and the minus key: the last dash is the key, the one before it joins.
        match text.strip_suffix("--") {
            Some(head) => format!("{}+-", head.replace('-', "+")),
            None => text.replace('-', "+"),
        }
    };
    if let Some((modifiers, key)) = split(&joined) {
        let key = if key == "-" { "minus" } else { key };
        let names: Option<Vec<&str>> = modifiers.split('+').map(plus_name).collect();
        if let Some(names) = names {
            let mut written = String::new();
            for (_, name) in WRITTEN_ORDER {
                if names.contains(&name) {
                    written.push_str(name);
                    written.push('+');
                }
            }
            written.push_str(key);
            if written != text && Chord::parse(&written, kind, &AnyKeyName).is_ok() {
                return format!("\"{text}\" is not a chord: write {written}");
            }
        }
    }
    let message = error.message();
    let reason = message
        .split_once(". Write ")
        .map_or(message.as_str(), |(reason, _)| reason);
    // The matcher's instruction to use angle brackets is replaced, not kept beside the plus-form one.
    let reason = reason
        .strip_suffix(": put each modifier in angle brackets before the key")
        .unwrap_or(reason);
    format!("{reason}. Write a chord as modifiers and a key joined by +, such as Super+Alt+F9")
}

/// The plus form of a parsed chord: the modifiers in the matcher's written order, then the key as written.
fn write(chord: &Chord) -> String {
    let mut text = String::new();
    for (modifier, name) in WRITTEN_ORDER {
        if chord.modifiers().contains(modifier) {
            text.push_str(name);
            text.push('+');
        }
    }
    match chord.key() {
        Key::BareSuper => return "Super".to_owned(),
        key => text.push_str(&key.to_string()),
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_spellings_of_one_chord_are_one_text() {
        assert_eq!(canonical("Super+Shift+1").as_deref(), Ok("Shift+Super+1"));
        assert_eq!(canonical("Shift+Super+1").as_deref(), Ok("Shift+Super+1"));
        assert_eq!(canonical("super+shift+1").as_deref(), Ok("Shift+Super+1"));
    }

    #[test]
    fn the_matchers_aliases_are_read_as_it_reads_them() {
        assert_eq!(canonical("Ctrl+q").as_deref(), Ok("Control+q"));
        assert_eq!(canonical("Primary+q").as_deref(), Ok("Control+q"));
        assert_eq!(canonical("Mod1+q").as_deref(), Ok("Alt+q"));
        assert_eq!(
            canonical("Control+Alt+Meta+Super+Hyper+Shift+x").as_deref(),
            Ok("Shift+Control+Alt+Meta+Super+Hyper+x")
        );
    }

    #[test]
    fn a_key_name_keeps_its_case() {
        assert_eq!(canonical("Super+q").as_deref(), Ok("Super+q"));
        assert_eq!(canonical("Super+Q").as_deref(), Ok("Super+Q"));
        assert_eq!(canonical("Super+Return").as_deref(), Ok("Super+Return"));
    }

    #[test]
    fn a_plus_key_is_written_with_the_plus_word() {
        assert_eq!(canonical("Super++").as_deref(), Ok("Super+plus"));
    }

    #[test]
    fn a_name_the_matcher_refuses_is_an_error_with_its_message() {
        for text in ["Mod4+q", "Logo+q", "Super+Super+q", "Super+"] {
            assert!(canonical(text).is_err(), "{text} must be refused");
        }
        let message = canonical("Mod4+q").expect_err("mod4 is refused");
        assert!(message.contains("Mod4"), "{message}");
    }

    #[test]
    fn a_pointer_chord_is_read_as_one() {
        assert_eq!(canonical("Super+Button1").as_deref(), Ok("Super+Button1"));
        assert!(canonical("Button1+Super").is_err());
    }

    #[test]
    fn a_bare_pointer_button_is_read_as_a_pointer_chord_and_so_needs_a_modifier_below_button8() {
        assert!(canonical("Button1").is_err(), "a bare Button1 swallows every click");
        assert_eq!(canonical("Button8").as_deref(), Ok("Button8"));
    }

    #[test]
    fn a_refused_chord_is_answered_in_the_plus_form_a_name_here_is_read_in() {
        for (text, written) in [
            ("command+foo", "Super+foo"),
            ("option+bar", "Alt+bar"),
            ("Mod4+Shift+q", "Shift+Super+q"),
            ("Logo+q", "Super+q"),
        ] {
            let message = canonical(text).expect_err(text);
            assert!(message.ends_with(&format!("write {written}")), "{message}");
            assert!(!message.contains('<'), "{message}");
        }
        // A name with no portable key gets the matcher's reason and the plus form to write.
        let message = canonical("Mod2+q").expect_err("mod2");
        assert!(!message.contains('<'), "{message}");
        assert!(message.ends_with("such as Super+Alt+F9"), "{message}");
    }

    #[test]
    fn a_dash_or_space_joined_chord_gets_one_instruction_in_the_plus_form() {
        // The matcher answers these with its angle-bracket form; config.kdl reads only the plus form.
        for (text, written) in [("ctrl-q", "Control+q"), ("super shift q", "Shift+Super+q")] {
            let message = canonical(text).expect_err(text);
            assert_eq!(message, format!("\"{text}\" is not a chord: write {written}"));
        }
    }

    #[test]
    fn the_minus_key_is_answered_with_its_name() {
        // `-` is no key name: the matcher reads the minus key as `minus`, as it reads the plus key as `plus`.
        assert_eq!(canonical("Control+minus").as_deref(), Ok("Control+minus"));
        for (text, written) in [
            ("ctrl--", "Control+minus"),
            ("ctrl-shift--", "Shift+Control+minus"),
            ("ctrl -", "Control+minus"),
            ("Ctrl+-", "Control+minus"),
        ] {
            let message = canonical(text).expect_err(text);
            assert_eq!(message, format!("\"{text}\" is not a chord: write {written}"));
        }
    }

    #[test]
    fn a_chord_that_lost_its_key_has_the_shape_of_a_chord() {
        assert!(looks_like_chord("Super+"));
        assert!(looks_like_chord("Ctrl+Shift+"));
        assert!(!looks_like_chord("a+"));
        assert!(!looks_like_chord("+"));
        assert!(!looks_like_chord("firefox+"));
    }

    #[test]
    fn the_shape_of_a_chord_needs_modifier_words_before_the_last_plus() {
        assert!(looks_like_chord("Super+Return"));
        assert!(looks_like_chord("Mod4+q"));
        assert!(looks_like_chord("Super++"));
        assert!(!looks_like_chord("Return"));
        assert!(!looks_like_chord("firefox+nightly"));
        assert!(!looks_like_chord("a+b"));
        assert!(!looks_like_chord("+q"));
    }

    #[test]
    fn a_bare_key_is_only_the_key_it_names() {
        // Without the annotation this is not a chord; with it, the matcher takes the key as it stands.
        assert!(!looks_like_chord("Print"));
    }
}
