//! The plugin's block of `config.kdl`: the key that cycles, the windows it cycles through and the size of a thumbnail.
//!
//! ```kdl
//! window-switcher {
//!     binding "Alt+Tab"           // Alt+Shift+Tab goes the other way
//!     scope "workspace"           // or "all": every workspace's windows
//!     thumbnail-size 200          // the width of a thumbnail, in logical pixels
//! }
//! ```
//!
//! Each key may be written as a property of the block too (`window-switcher scope="all"`). A key with a mistake is reported with
//! its place and keeps its default.

use gnoblin::config::{Block, Problem};

/// The keys of the block.
const KEYS: &[&str] = &["binding", "reverse-binding", "scope", "thumbnail-size"];

/// The key that cycles when the block names none.
pub(crate) const DEFAULT_BINDING: &str = "Alt+Tab";

/// The width of a thumbnail when the block names none, and the range `thumbnail-size` takes.
pub(crate) const DEFAULT_THUMBNAIL: f64 = 200.0;
const THUMBNAIL_RANGE: std::ops::RangeInclusive<i64> = 64..=512;

/// Which windows the switcher cycles through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Scope {
    /// The windows of the active workspace.
    #[default]
    Workspace,
    /// Every window of every workspace.
    All,
}

/// A modifier a chord holds, by the keysyms of the keys that hold it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Modifier {
    Alt,
    Shift,
    Ctrl,
    Super,
}

impl Modifier {
    /// The modifier a chord's word names (`Alt`, `<Alt>`, `Mod1`, ...), or `None` for a word that is no modifier.
    fn named(word: &str) -> Option<Modifier> {
        let word = word.trim_start_matches('<').trim_end_matches('>');
        Some(match word.to_ascii_lowercase().as_str() {
            "alt" | "mod1" | "meta" => Modifier::Alt,
            "shift" => Modifier::Shift,
            "ctrl" | "control" | "primary" => Modifier::Ctrl,
            "super" | "logo" | "mod4" | "win" => Modifier::Super,
            _ => return None,
        })
    }

    /// The keysyms of the keys that hold the modifier: its left and right key, and Meta's for Alt. A key is known by what the
    /// keymap makes it, so a layout that moves a modifier to another key (`caps:super`, `altwin:swap_alt_win`) moves it here too.
    pub(crate) fn keysyms(self) -> &'static [u32] {
        match self {
            // Alt_L, Alt_R, Meta_L, Meta_R.
            Modifier::Alt => &[0xffe9, 0xffea, 0xffe7, 0xffe8],
            // Shift_L, Shift_R.
            Modifier::Shift => &[0xffe1, 0xffe2],
            // Control_L, Control_R.
            Modifier::Ctrl => &[0xffe3, 0xffe4],
            // Super_L, Super_R.
            Modifier::Super => &[0xffeb, 0xffec],
        }
    }
}

/// A chord split into its modifiers and its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chord {
    /// As written.
    pub(crate) text: String,
    pub(crate) modifiers: Vec<Modifier>,
    pub(crate) key: String,
}

impl Chord {
    /// Reads `Alt+Tab` or `<Alt>Tab`: modifiers, then the key.
    pub(crate) fn parse(text: &str) -> Result<Chord, String> {
        let spaced = text.replace('>', ">+");
        let words: Vec<&str> = spaced
            .split('+')
            .map(str::trim)
            .filter(|word| !word.is_empty())
            .collect();
        let Some((key, held)) = words.split_last() else {
            return Err("a binding names a key: write it as `Alt+Tab`".to_owned());
        };
        if Modifier::named(key).is_some() {
            return Err(format!(
                "`{text}` ends in a modifier: a binding ends in the key it presses, as `Alt+Tab`"
            ));
        }
        let mut modifiers = Vec::new();
        for word in held {
            let Some(modifier) = Modifier::named(word) else {
                return Err(format!(
                    "`{word}` in `{text}` is no modifier: use Alt, Shift, Ctrl or Super"
                ));
            };
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        }
        Ok(Chord {
            text: text.to_owned(),
            modifiers,
            key: (*key).to_owned(),
        })
    }

    /// The chord that cycles the other way: this one with Shift held too, or `None` when it holds Shift already.
    pub(crate) fn reversed(&self) -> Option<Chord> {
        if self.modifiers.contains(&Modifier::Shift) {
            return None;
        }
        let mut words: Vec<String> = self.modifiers.iter().map(|modifier| format!("{modifier:?}")).collect();
        words.push("Shift".to_owned());
        words.push(self.key.clone());
        let mut modifiers = self.modifiers.clone();
        modifiers.push(Modifier::Shift);
        Some(Chord {
            text: words.join("+"),
            modifiers,
            key: self.key.clone(),
        })
    }
}

/// What the block says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub(crate) binding: Chord,
    /// The chord that cycles backwards, if any.
    pub(crate) reverse: Option<Chord>,
    pub(crate) scope: Scope,
    /// The width of one thumbnail in logical pixels.
    pub(crate) thumbnail: f64,
}

impl Default for Settings {
    fn default() -> Settings {
        let binding = Chord::parse(DEFAULT_BINDING).expect("the default binding reads");
        Settings {
            reverse: binding.reversed(),
            binding,
            scope: Scope::Workspace,
            thumbnail: DEFAULT_THUMBNAIL,
        }
    }
}

/// The settings `block` gives, and a problem for each mistake; a key with a mistake keeps its default.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    let chord = |name: &str, problems: &mut Vec<Problem>| -> Option<Chord> {
        let node = match block.get(name) {
            Ok(node) => node?,
            Err(problem) => {
                problems.push(problem);
                return None;
            }
        };
        match node.string().map(Chord::parse) {
            Ok(Ok(chord)) => Some(chord),
            Ok(Err(message)) => {
                problems.push(node.problem(format!("`{name}`: {message}")));
                None
            }
            Err(problem) => {
                problems.push(problem);
                None
            }
        }
    };
    if let Some(binding) = chord("binding", &mut problems) {
        settings.reverse = binding.reversed();
        settings.binding = binding;
    }
    if let Some(reverse) = chord("reverse-binding", &mut problems) {
        settings.reverse = Some(reverse);
    }
    match block.get("scope") {
        Ok(Some(node)) => match node.string() {
            Ok("workspace") => settings.scope = Scope::Workspace,
            Ok("all") => settings.scope = Scope::All,
            Ok(other) => problems.push(node.problem(format!("`scope` is workspace or all, not {other:?}"))),
            Err(problem) => problems.push(problem),
        },
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    match block.get("thumbnail-size") {
        Ok(Some(node)) => match node.int() {
            Ok(size) if THUMBNAIL_RANGE.contains(&size) => settings.thumbnail = size as f64,
            Ok(size) => problems.push(node.problem(format!(
                "`thumbnail-size` is a width from {} to {} pixels, not {size}",
                THUMBNAIL_RANGE.start(),
                THUMBNAIL_RANGE.end()
            ))),
            Err(problem) => problems.push(problem),
        },
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    (settings, problems)
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        let dir = std::env::temp_dir().join(format!(
            "window-switcher-{}-{:x}",
            std::process::id(),
            text.bytes()
                .fold(0u64, |hash, byte| hash.wrapping_mul(31).wrapping_add(u64::from(byte)))
        ));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads: {found:?}");
        let block = sections
            .iter()
            .find(|section| section.name == "window-switcher")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_is_alt_tab_on_the_active_workspace() {
        let (settings, problems) = read_text("");
        assert!(problems.is_empty());
        assert_eq!(settings.binding.text, "Alt+Tab");
        assert_eq!(settings.binding.modifiers, [Modifier::Alt]);
        assert_eq!(
            settings.reverse.map(|chord| chord.text),
            Some("Alt+Shift+Tab".to_owned())
        );
        assert_eq!(settings.scope, Scope::Workspace);
        assert_eq!(settings.thumbnail, DEFAULT_THUMBNAIL);
    }

    #[test]
    fn the_block_sets_the_key_the_scope_and_the_size() {
        let (settings, problems) =
            read_text("window-switcher {\n    binding \"Super+Tab\"\n    scope \"all\"\n    thumbnail-size 320\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.binding.modifiers, [Modifier::Super]);
        assert_eq!(settings.binding.key, "Tab");
        assert_eq!(
            settings.reverse.map(|chord| chord.text),
            Some("Super+Shift+Tab".to_owned())
        );
        assert_eq!(settings.scope, Scope::All);
        assert_eq!(settings.thumbnail, 320.0);
    }

    #[test]
    fn the_keys_may_be_properties_of_the_block() {
        let (settings, problems) = read_text("window-switcher scope=\"all\" binding=\"<Alt>grave\"\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.scope, Scope::All);
        assert_eq!(settings.binding.modifiers, [Modifier::Alt]);
        assert_eq!(settings.binding.key, "grave");
    }

    #[test]
    fn a_mistake_is_reported_with_its_line_and_keeps_the_default() {
        let (settings, problems) = read_text(
            "window-switcher {\n    scope \"everything\"\n    thumbnail-size 9000\n    binding \"Hyper+Tab\"\n    colour 3\n}\n",
        );
        assert_eq!(settings, Settings::default());
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(":2:") && problem.contains("workspace or all"))
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(":3:") && problem.contains("64 to 512"))
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(":4:") && problem.contains("`Hyper`"))
        );
        assert!(problems.iter().any(|problem| problem.contains("colour")));
    }

    #[test]
    fn a_binding_with_shift_has_no_reverse_unless_one_is_named() {
        let (settings, _) = read_text("window-switcher binding=\"Alt+Shift+Tab\"\n");
        assert_eq!(settings.reverse, None);
        let (settings, problems) =
            read_text("window-switcher {\n    binding \"Alt+Tab\"\n    reverse-binding \"Alt+grave\"\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.reverse.map(|chord| chord.text), Some("Alt+grave".to_owned()));
    }

    #[test]
    fn a_binding_must_end_in_a_key() {
        assert!(Chord::parse("Alt+").is_err());
        assert!(Chord::parse("Alt+Shift").is_err());
        assert!(Chord::parse("").is_err());
        assert_eq!(Chord::parse("F12").map(|chord| chord.modifiers), Ok(Vec::new()));
    }
}
