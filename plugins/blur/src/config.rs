//! The plugin's block of `config.kdl`, as the core gives it (`g.config()`, `g.on_config`): how the blur looks, and which windows it
//! is behind.
//!
//! ```kdl
//! blur {
//!     radius 12
//!     passes 3
//!     downscale 2
//!     noise 0.02
//!     tint red=1.0 green=1.0 blue=1.0 alpha=0.1
//!     grade {
//!         saturation 1.2
//!     }
//!     window app-id-regex="^(foot|kitty)$"
//! }
//! ```
//!
//! `tint` and `grade` take their keys as properties or as children (`Node::key`). `window` is one match of
//! `gnoblin-window-match`, in either form; a regex names several apps. `config.kdl` merges a key written again into the one
//! before it (a later one wins), so each key is read once. Every mistake is a problem with its file and line: a setting with a
//! mistake keeps its default, and a `window` with a mistake names no window.

use gnoblin::config::{Block, Key, Node, Problem};
use gnoblin_window_match::Match;

use crate::program::{DOWNSCALES, MAX_PASSES, MAX_RADIUS, Settings};

/// The keys of the block.
const KEYS: &[&str] = &["radius", "passes", "downscale", "noise", "tint", "grade", "window"];
/// The keys of `tint`, each a number from 0 to 1, all of them needed.
const TINT: [&str; 4] = ["red", "green", "blue", "alpha"];
/// The keys of `grade`, each a gain from 0 to 2; one not written is 1, which changes nothing.
const GRADE: [&str; 3] = ["saturation", "brightness", "contrast"];

/// What the block says.
#[derive(Clone, Debug, Default)]
pub(crate) struct Config {
    /// How the blur looks.
    pub settings: Settings,
    /// The windows it is behind: those that pass this match. `None` names no window.
    pub window: Option<Match>,
}

/// Reads `block`; the problems are every mistake in it, in the order written.
pub(crate) fn read(block: &Block) -> (Config, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    if let Some(node) = block.get("radius") {
        keep(&mut settings.radius, number(node, 0.0, MAX_RADIUS), &mut problems);
    }
    if let Some(node) = block.get("passes") {
        let passes = whole(
            node,
            |passes| (1..=i64::from(MAX_PASSES)).contains(&passes),
            || format!("a whole number from 1 to {MAX_PASSES}"),
        );
        keep(&mut settings.passes, passes, &mut problems);
    }
    if let Some(node) = block.get("downscale") {
        let downscale = whole(
            node,
            |scale| DOWNSCALES.iter().any(|known| i64::from(*known) == scale),
            || {
                let known: Vec<String> = DOWNSCALES.iter().map(u32::to_string).collect();
                format!("one of {}", known.join(", "))
            },
        );
        keep(&mut settings.downscale, downscale, &mut problems);
    }
    if let Some(node) = block.get("noise") {
        keep(&mut settings.noise, number(node, 0.0, 1.0), &mut problems);
    }
    if let Some(node) = block.get("tint") {
        keep(&mut settings.tint, tint(node), &mut problems);
    }
    if let Some(node) = block.get("grade") {
        match grade(node) {
            Ok([saturation, brightness, contrast]) => {
                settings.saturation = saturation;
                settings.brightness = brightness;
                settings.contrast = contrast;
            }
            Err(problem) => problems.push(problem),
        }
    }
    let window = block.get("window").and_then(|node| match Match::parse(node) {
        Ok(test) => Some(test),
        Err(problem) => {
            problems.push(problem);
            problems.push(node.problem("`window` names no window until it is fixed"));
            None
        }
    });
    (Config { settings, window }, problems)
}

/// Puts `read` in `slot`, or its problem in `problems`.
fn keep<T>(slot: &mut T, read: Result<T, Problem>, problems: &mut Vec<Problem>) {
    match read {
        Ok(value) => *slot = value,
        Err(problem) => problems.push(problem),
    }
}

/// The number of `name 0.5`, from `min` to `max`.
fn number(node: &Node, min: f64, max: f64) -> Result<f64, Problem> {
    let value = node.float()?;
    in_range(value, min, max).ok_or_else(|| {
        node.problem(format!(
            "`{}` takes a number from {min} to {max}, not {value}",
            node.name()
        ))
    })
}

/// The whole number of `name 3` that `fits`; `wanted` says what fits.
fn whole(node: &Node, fits: impl Fn(i64) -> bool, wanted: impl Fn() -> String) -> Result<u32, Problem> {
    let value = node.int()?;
    u32::try_from(value)
        .ok()
        .filter(|_| fits(value))
        .ok_or_else(|| node.problem(format!("`{}` takes {}, not {value}", node.name(), wanted())))
}

/// `value` when it is a number from `min` to `max`.
fn in_range(value: f64, min: f64, max: f64) -> Option<f64> {
    (value.is_finite() && (min..=max).contains(&value)).then_some(value)
}

/// The number of the key `key`, from `min` to `max`.
fn key_number(node: &Node, key: &Key<'_>, name: &str, min: f64, max: f64) -> Result<f64, Problem> {
    let value = key.float()?;
    in_range(value, min, max).ok_or_else(|| {
        key.problem(format!(
            "`{name}` of `{}` takes a number from {min} to {max}, not {value}",
            node.name()
        ))
    })
}

/// Checks that an entry of keys (`tint`, `grade`) has no argument and only `known` keys.
fn keys_only(node: &Node, known: &[&str]) -> Result<(), Problem> {
    if !node.args().is_empty() {
        let keys: Vec<String> = known.iter().map(|key| format!("{key}=…")).collect();
        return Err(node.problem(format!(
            "`{}` takes keys, as properties or children: `{} {}`",
            node.name(),
            node.name(),
            keys.join(" ")
        )));
    }
    match node.unknown_keys(known).into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok(()),
    }
}

/// `tint red=… green=… blue=… alpha=…`: the colour and how much of it, each 0 to 1.
fn tint(node: &Node) -> Result<[f64; 4], Problem> {
    keys_only(node, &TINT)?;
    let mut tint = [0.0; 4];
    for (slot, name) in tint.iter_mut().zip(TINT) {
        let key = node
            .key(name)?
            .ok_or_else(|| node.problem(format!("`tint` needs `{name}`: write red, green, blue and alpha")))?;
        *slot = key_number(node, &key, name, 0.0, 1.0)?;
    }
    Ok(tint)
}

/// `grade saturation=… brightness=… contrast=…`: each a gain from 0 to 2, 1 when not written.
fn grade(node: &Node) -> Result<[f64; 3], Problem> {
    keys_only(node, &GRADE)?;
    let mut grade = [1.0; 3];
    for (slot, name) in grade.iter_mut().zip(GRADE) {
        if let Some(key) = node.key(name)? {
            *slot = key_number(node, &key, name, 0.0, 2.0)?;
        }
    }
    Ok(grade)
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};
    use gnoblin_window_match::Facts;

    use super::*;

    /// The block of the section `blur { … }` holding `text`, read as the session reads it.
    fn block(text: &str) -> Block {
        let dir = std::env::temp_dir().join(format!("blur-config-{}-{:x}", std::process::id(), seed(text)));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, format!("blur {{\n{text}}}\n")).expect("the file");
        let loaded = load(&path, &Options::default());
        assert!(
            loaded.diagnostics.is_empty(),
            "the file loads: {:?}",
            loaded.diagnostics
        );
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads: {found:?}");
        Block::from_records(&sections[0].block).expect("the records")
    }

    /// A name for the test's directory that differs between the texts of one test run.
    fn seed(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        })
    }

    fn read_text(text: &str) -> (Config, Vec<String>) {
        let (config, problems) = read(&block(text));
        (config, problems.iter().map(ToString::to_string).collect())
    }

    fn app(app_id: &str) -> Facts {
        Facts {
            app_id: app_id.to_owned(),
            kind: "normal".to_owned(),
            ..Facts::default()
        }
    }

    #[test]
    fn an_empty_block_is_the_default_look_and_no_window() {
        let (config, problems) = read_text("");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(config.settings, Settings::default());
        assert!(config.window.is_none());
    }

    #[test]
    fn every_setting_is_read_and_tint_and_grade_take_either_form() {
        let props = "    radius 20\n    passes 2\n    downscale 4\n    noise 0.5\n    tint red=1 green=0.5 blue=0.25 alpha=0.1\n    grade saturation=1.5 contrast=0.8\n";
        let children = "    radius 20\n    passes 2\n    downscale 4\n    noise 0.5\n    tint {\n        red 1\n        green 0.5\n        blue 0.25\n        alpha 0.1\n    }\n    grade {\n        saturation 1.5\n        contrast 0.8\n    }\n";
        for text in [props, children] {
            let (config, problems) = read_text(text);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                config.settings,
                Settings {
                    radius: 20.0,
                    passes: 2,
                    downscale: 4,
                    noise: 0.5,
                    tint: [1.0, 0.5, 0.25, 0.1],
                    saturation: 1.5,
                    brightness: 1.0,
                    contrast: 0.8,
                }
            );
        }
    }

    #[test]
    fn the_window_is_a_match_in_either_form() {
        let (props, problems) = read_text("    window app-id-regex=\"^(foot|kitty)$\" type=\"normal\"\n");
        assert!(problems.is_empty(), "{problems:?}");
        let (children, problems) =
            read_text("    window {\n        app-id-regex \"^(foot|kitty)$\"\n        type \"normal\"\n    }\n");
        assert!(problems.is_empty(), "{problems:?}");
        for config in [props, children] {
            let test = config.window.expect("a match");
            assert!(test.matches(&app("foot")));
            assert!(test.matches(&app("kitty")));
            assert!(!test.matches(&app("firefox")));
            assert!(!test.matches(&Facts {
                kind: "dialog".to_owned(),
                ..app("foot")
            }));
        }
    }

    #[test]
    fn a_key_written_again_wins_as_config_kdl_merges_it() {
        let (config, problems) = read_text(
            "    radius 4\n    window app-id=\"foot\"\n    radius 8\n    window {\n        app-id \"kitty\"\n    }\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(config.settings.radius, 8.0);
        let test = config.window.expect("a match");
        assert!(test.matches(&app("kitty")) && !test.matches(&app("foot")));
    }

    #[test]
    fn a_mistake_names_its_line_and_keeps_the_default_or_names_no_window() {
        let (config, problems) = read_text(
            "    radius 500\n    passes 0\n    downscale 3\n    tint red=1 green=1 blue=1\n    grade {\n        saturation 3\n    }\n    radius-x 1\n    window colour=\"red\"\n",
        );
        assert_eq!(
            config.settings,
            Settings::default(),
            "every setting with a mistake keeps its default"
        );
        assert!(config.window.is_none(), "a window with a mistake names no window");
        let expected = [
            ("config.kdl:9:", "`radius-x`"),
            ("config.kdl:2:", "`radius` takes a number from 0 to 100, not 500"),
            ("config.kdl:3:", "`passes` takes a whole number from 1 to 8, not 0"),
            ("config.kdl:4:", "`downscale` takes one of 1, 2, 4, 8, not 3"),
            ("config.kdl:5:", "`tint` needs `alpha`"),
            (
                "config.kdl:7:",
                "`saturation` of `grade` takes a number from 0 to 2, not 3",
            ),
            ("config.kdl:10:", "`colour` is not something a match tests"),
            ("config.kdl:10:", "`window` names no window until it is fixed"),
        ];
        assert_eq!(problems.len(), expected.len(), "{problems:#?}");
        for (problem, (line, text)) in problems.iter().zip(expected) {
            assert!(
                problem.contains(line) && problem.contains(text),
                "{problem} lacks {line} {text}"
            );
        }
    }
}
