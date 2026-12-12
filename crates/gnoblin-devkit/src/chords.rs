//! The key chords the *Send keys* menu sends to the session: Super+L, the chords the bundled plugins bind by default,
//! and the chords of the session's own `shortcuts` block.
//!
//! The desktop the devkit runs on may keep a chord for itself, so the menu sends it without the host keyboard: each
//! key of the chord is pressed in order and released in the reverse order, as evdev codes over the devkit link
//! ([`crate::display::DisplayHandle::chord`]), the path the window's own keys take. The session reads the codes with
//! the host keyboard's keymap, as it reads typed keys.
//!
//! Each chord says what it does: the name of the session's `shortcuts` entry that binds it, else what the bundled
//! plugin that binds it by default does with it. Super+L is in the list because desktops lock the screen with it; no bundled
//! plugin binds it. A `shortcuts` entry whose chord names a key this module has no code for is left out
//! ([`keys_of`]).

use std::path::Path;

/// The evdev codes of the modifiers a chord holds, the left key of each.
const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_LEFTALT: u32 = 56;
const KEY_LEFTMETA: u32 = 125;

/// The evdev codes of the other keys a chord may end in, by their XKB keysym name, lower case. Letters and digits are
/// [`letter_code`]'s.
const NAMED_KEYS: &[(&str, u32)] = &[
    ("escape", 1),
    ("minus", 12),
    ("equal", 13),
    ("backspace", 14),
    ("tab", 15),
    ("return", 28),
    ("semicolon", 39),
    ("apostrophe", 40),
    ("grave", 41),
    ("backslash", 43),
    ("comma", 51),
    ("period", 52),
    ("slash", 53),
    ("space", 57),
    ("f1", 59),
    ("f2", 60),
    ("f3", 61),
    ("f4", 62),
    ("f5", 63),
    ("f6", 64),
    ("f7", 65),
    ("f8", 66),
    ("f9", 67),
    ("f10", 68),
    ("f11", 87),
    ("f12", 88),
    ("print", 99),
    ("home", 102),
    ("up", 103),
    ("prior", 104),
    ("page_up", 104),
    ("left", 105),
    ("right", 106),
    ("end", 107),
    ("down", 108),
    ("next", 109),
    ("page_down", 109),
    ("insert", 110),
    ("delete", 111),
    ("xf86audiomute", 113),
    ("xf86audiolowervolume", 114),
    ("xf86audioraisevolume", 115),
    ("xf86audionext", 163),
    ("xf86audioplay", 164),
    ("xf86audioprev", 165),
    ("xf86monbrightnessdown", 224),
    ("xf86monbrightnessup", 225),
    ("xf86audiomicmute", 248),
];

/// The evdev code of a letter or digit key, by its name (`l`, `L`, `1`).
fn letter_code(name: &str) -> Option<u32> {
    const LETTERS: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";
    const LETTER_CODES: [u32; 26] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
    ];
    let [byte] = name.as_bytes() else {
        return None;
    };
    let byte = byte.to_ascii_lowercase();
    match byte {
        b'1'..=b'9' => Some(u32::from(byte - b'1') + 2),
        b'0' => Some(11),
        _ => LETTERS
            .iter()
            .position(|&letter| letter == byte)
            .map(|index| LETTER_CODES[index]),
    }
}

/// The evdev code of a modifier, by the names a binding spells it with.
fn modifier_code(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "super" | "logo" | "mod4" | "win" => Some(KEY_LEFTMETA),
        "ctrl" | "control" | "primary" => Some(KEY_LEFTCTRL),
        "alt" | "mod1" => Some(KEY_LEFTALT),
        "shift" => Some(KEY_LEFTSHIFT),
        _ => None,
    }
}

/// The evdev codes of a binding's chord, the modifiers first, in either spelling (`Super+Shift+Escape`,
/// `<Super><Shift>Escape`); `None` for a chord with a key this module has no code for, a pointer button among them.
#[must_use]
pub fn keys_of(binding: &str) -> Option<Vec<u32>> {
    let words: Vec<&str> = if binding.starts_with('<') {
        let (held, key) = binding.rsplit_once('>')?;
        held.split('>')
            .map(|word| word.trim_start_matches('<'))
            .chain([key])
            .collect()
    } else {
        binding.split('+').collect()
    };
    let (key, held) = words.split_last()?;
    let mut keys = Vec::with_capacity(words.len());
    for word in held {
        let code = modifier_code(word.trim())?;
        if !keys.contains(&code) {
            keys.push(code);
        }
    }
    let key = key.trim();
    let code = modifier_code(key).or_else(|| letter_code(key)).or_else(|| {
        let lower = key.to_ascii_lowercase();
        NAMED_KEYS
            .iter()
            .find(|(name, _)| *name == lower)
            .map(|&(_, code)| code)
    })?;
    keys.push(code);
    Some(keys)
}

/// One chord of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    /// The chord as the menu shows it.
    pub name: String,
    /// The evdev codes of its keys, the modifiers first, in the order they are pressed.
    pub keys: Vec<u32>,
    /// What it does: the session's `shortcuts` entry that binds it, or the bundled plugin's default; `None` when
    /// nothing is known to bind it.
    pub action: Option<String>,
}

/// The chords every menu has, with what the bundled plugin that binds each by default does with it: `overview`
/// (`super-tap true`), `launcher` (`Super+space`), `workspace-switcher` (Super+1 to Super+9 show the declared workspace
/// at that position; the menu has the first two), `window-state` (`Super+Shift+H`), `window-switcher` (`Alt+Tab`,
/// backwards with Shift) and `window-menu` (`Alt+space`, `Alt+F7`, `Alt+F8`). Super+L comes first and no plugin binds
/// it.
pub const DEFAULTS: &[(&str, Option<&str>)] = &[
    ("Super+L", None),
    ("Super", Some("Overview")),
    ("Super+Space", Some("Launcher")),
    ("Super+1", Some("Workspace 1")),
    ("Super+2", Some("Workspace 2")),
    ("Super+Shift+H", Some("Bring back a minimised window")),
    ("Alt+Tab", Some("Next window")),
    ("Alt+Shift+Tab", Some("Previous window")),
    ("Alt+Space", Some("Window menu")),
    ("Alt+F7", Some("Move window")),
    ("Alt+F8", Some("Resize window")),
];

/// One entry of the session's `shortcuts` block: its name and its chord as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    /// The entry's name (`lock`).
    pub name: String,
    /// Its `binding` (`Super+Shift+Escape`).
    pub binding: String,
}

/// The entries of the `shortcuts` block of `config`, read with its includes as the session reads it; none when the file
/// cannot be read. An entry with `enable false` is left out.
#[must_use]
pub fn session_shortcuts(config: &Path) -> Vec<Shortcut> {
    let loaded = gnoblin_kdl::load(config, &gnoblin_kdl::Options::default());
    if loaded.has_errors() {
        return Vec::new();
    }
    let text = |node: &gnoblin_kdl::Node, key: &str| -> Option<String> {
        node.prop(key)
            .map(|prop| &prop.value)
            .or_else(|| {
                node.child(key)
                    .and_then(|child| child.args.first())
                    .map(|arg| &arg.value)
            })
            .and_then(gnoblin_kdl::Scalar::as_str)
            .map(str::to_owned)
    };
    let off = |node: &gnoblin_kdl::Node| {
        node.prop("enable")
            .map(|prop| &prop.value)
            .or_else(|| {
                node.child("enable")
                    .and_then(|child| child.args.first())
                    .map(|arg| &arg.value)
            })
            .and_then(gnoblin_kdl::Scalar::as_bool)
            == Some(false)
    };
    loaded
        .nodes
        .iter()
        .filter(|node| node.name == "shortcuts")
        .flat_map(gnoblin_kdl::Node::kids)
        .filter(|entry| !off(entry))
        .filter_map(|entry| {
            let name = match (entry.name.as_str(), entry.args.as_slice()) {
                ("shortcut", [key]) => key.value.as_str()?.to_owned(),
                (name, _) => name.to_owned(),
            };
            Some(Shortcut {
                name,
                binding: text(entry, "binding")?,
            })
        })
        .collect()
}

/// The menu's chords: [`DEFAULTS`] in their order, then each of the session's `shortcuts` chords that is not one of
/// them, in the block's order. A chord the session binds is labelled with its entry's name.
#[must_use]
pub fn menu(session: &[Shortcut]) -> Vec<Chord> {
    let bound = |keys: &[u32]| {
        session
            .iter()
            .find(|shortcut| keys_of(&shortcut.binding).as_deref() == Some(keys))
            .map(|shortcut| shortcut.name.clone())
    };
    let mut chords: Vec<Chord> = DEFAULTS
        .iter()
        .filter_map(|&(name, action)| {
            let keys = keys_of(name)?;
            Some(Chord {
                name: name.to_owned(),
                action: bound(&keys).or_else(|| action.map(str::to_owned)),
                keys,
            })
        })
        .collect();
    for shortcut in session {
        let Some(keys) = keys_of(&shortcut.binding) else {
            continue;
        };
        if chords.iter().any(|chord| chord.keys == keys) {
            continue;
        }
        chords.push(Chord {
            name: shortcut.binding.clone(),
            keys,
            action: Some(shortcut.name.clone()),
        });
    }
    chords
}

/// The key edges that send `keys`: each pressed in order, then each released in the reverse order.
pub fn edges(keys: &[u32]) -> impl Iterator<Item = (u32, bool)> + '_ {
    keys.iter()
        .map(|&code| (code, true))
        .chain(keys.iter().rev().map(|&code| (code, false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_presses_its_keys_in_order_and_releases_them_in_reverse() {
        let edges: Vec<(u32, bool)> = edges(&[125, 42, 35]).collect();
        assert_eq!(
            edges,
            [
                (125, true),
                (42, true),
                (35, true),
                (35, false),
                (42, false),
                (125, false)
            ]
        );
    }

    #[test]
    fn a_binding_reads_in_either_spelling_and_an_unknown_key_reads_as_none() {
        assert_eq!(keys_of("Super+L"), Some(vec![125, 38]));
        assert_eq!(keys_of("Super+l"), Some(vec![125, 38]));
        assert_eq!(keys_of("<Super><Shift>Escape"), Some(vec![125, 42, 1]));
        assert_eq!(keys_of("Super+Shift+Escape"), Some(vec![125, 42, 1]));
        assert_eq!(keys_of("Super+Control+Left"), Some(vec![125, 29, 105]));
        assert_eq!(keys_of("Alt+F4"), Some(vec![56, 62]));
        assert_eq!(keys_of("Super"), Some(vec![125]));
        assert_eq!(keys_of("Super+1"), Some(vec![125, 2]));
        assert_eq!(keys_of("XF86MonBrightnessUp"), Some(vec![225]));
        assert_eq!(keys_of("Super+Ctrl+Button1"), None, "a pointer button is no key");
        assert_eq!(keys_of("Hyper+q"), None, "an unknown modifier");
    }

    #[test]
    fn the_menu_keeps_the_defaults_first_and_labels_and_adds_the_sessions_shortcuts() {
        let session = [
            Shortcut {
                name: "lock".to_owned(),
                binding: "Super+Shift+Escape".to_owned(),
            },
            Shortcut {
                name: "lock-too".to_owned(),
                binding: "<Super>l".to_owned(),
            },
            Shortcut {
                name: "spin".to_owned(),
                binding: "Super+Ctrl+Button1".to_owned(),
            },
        ];
        let chords = menu(&session);
        assert_eq!(chords.len(), DEFAULTS.len() + 1, "{chords:#?}");
        assert_eq!(chords[0].name, "Super+L");
        assert_eq!(
            chords[0].action.as_deref(),
            Some("lock-too"),
            "the session's name for a default"
        );
        assert_eq!(
            chords[1].action.as_deref(),
            Some("Overview"),
            "the plugin's default otherwise"
        );
        let last = chords.last().expect("a chord");
        assert_eq!(
            (last.name.as_str(), last.keys.as_slice(), last.action.as_deref()),
            ("Super+Shift+Escape", [125, 42, 1].as_slice(), Some("lock"))
        );
        assert_eq!(menu(&[])[0].action, None, "nothing binds Super+L by default");
    }

    #[test]
    fn the_shortcuts_block_is_read_in_both_forms_and_a_switched_off_entry_is_left_out() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let config = dir.path().join("config.kdl");
        std::fs::write(
            &config,
            concat!(
                "shortcuts {\n",
                "    lock binding=\"Super+Shift+Escape\" command=\"gnoblinctl lock\"\n",
                "    terminal {\n        binding \"Super+Return\"\n        command \"foot\"\n    }\n",
                "    shortcut \"power\" binding=\"Super+Shift+E\" call=\"power-menu::open\"\n",
                "    old binding=\"Super+o\" command=\"true\" enable=false\n",
                "}\n",
            ),
        )
        .expect("config.kdl");
        let read = session_shortcuts(&config);
        let pairs: Vec<(&str, &str)> = read
            .iter()
            .map(|shortcut| (shortcut.name.as_str(), shortcut.binding.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("lock", "Super+Shift+Escape"),
                ("terminal", "Super+Return"),
                ("power", "Super+Shift+E")
            ]
        );
    }
}
