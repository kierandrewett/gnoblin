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
//!     rule "terminals" {
//!         window app-id-regex="^(foot|kitty)$"
//!         radius 8
//!     }
//!     rule "menus" {
//!         window app-id="wofi"
//!     }
//! }
//! ```
//!
//! The settings of the block are the defaults. Each `rule "name" { … }` holds one `window` (a match of `gnoblin-window-match`, in
//! either form) and any of the settings, which override the block's for the windows it matches. Rules are keyed blocks, which
//! `config.kdl` keeps apart by name, so rules of different names never replace one another.
//! When several rules match a window, the last one written wins. `tint` and `grade` take their keys as properties or as
//! children (`Node::key`). Every mistake is a problem with its file and line: a setting with a mistake keeps the value it would
//! have had, and a rule whose `window` is missing or has a mistake is left out.

use gnoblin::config::{Block, Key, Node, Problem, Value};
use gnoblin_window_match::Match;

use crate::program::{DOWNSCALES, MAX_PASSES, MAX_RADIUS, Settings};

/// The keys of the block.
const KEYS: &[&str] = &[
    "radius",
    "passes",
    "downscale",
    "noise",
    "tint",
    "grade",
    "rule",
    "window",
];
/// The keys of a rule.
const RULE_KEYS: &[&str] = &["radius", "passes", "downscale", "noise", "tint", "grade", "window"];
/// The keys of `tint`, each a number from 0 to 1, all of them needed.
const TINT: [&str; 4] = ["red", "green", "blue", "alpha"];
/// The keys of `grade`, each a gain from 0 to 2; one not written is 1, which changes nothing.
const GRADE: [&str; 3] = ["saturation", "brightness", "contrast"];

/// One `rule "name" { … }`: the windows it names and how their blur looks.
#[derive(Clone, Debug)]
pub(crate) struct Rule {
    /// The name of the rule, its key.
    pub name: String,
    /// The windows it names.
    pub window: Match,
    /// The block's settings with the rule's own over them.
    pub settings: Settings,
}

/// What the block says.
#[derive(Clone, Debug, Default)]
pub(crate) struct Config {
    /// How the blur looks where no rule says otherwise: a blur region a client asks for.
    pub settings: Settings,
    /// The rules, in the order written; the last that matches a window wins.
    pub rules: Vec<Rule>,
}

impl Config {
    /// The rule that decides for a window with `facts`: the last one written that matches it.
    pub(crate) fn rule_for(&self, facts: &gnoblin_window_match::Facts) -> Option<usize> {
        self.rules.iter().rposition(|rule| rule.window.matches(facts))
    }
}

/// Reads `block`; the problems are every mistake in it, in the order written.
pub(crate) fn read(block: &Block) -> (Config, Vec<Problem>) {
    let mut problems: Vec<Problem> = block
        .unknown(KEYS)
        .into_iter()
        .chain(block.all("window").map(|node| {
            node.problem("`window` goes in a rule: `rule \"name\" { window … }`; a block's `window` names no window")
        }))
        .collect();
    let settings = settings(|name| block.get(name), Settings::default(), &mut problems);
    let rules = block
        .all("rule")
        .filter_map(|node| rule(node, settings, &mut problems))
        .collect();
    (Config { settings, rules }, problems)
}

/// One rule over the block's `defaults`, or `None` when it names no window.
fn rule(node: &Node, defaults: Settings, problems: &mut Vec<Problem>) -> Option<Rule> {
    let name = match (node.args(), node.arg(0).and_then(Value::as_str)) {
        ([_], Some(name)) if node.props().is_empty() && node.has_block() => name.to_owned(),
        _ => {
            problems.push(node.problem("a rule is a named block: `rule \"name\" { window …; radius … }`"));
            return None;
        }
    };
    problems.extend(node.unknown(RULE_KEYS));
    let settings = settings(|key| node.child(key), defaults, problems);
    let window = match node
        .child("window")
        .and_then(|found| found.map(Match::parse).transpose())
    {
        Ok(Some(window)) => window,
        Err(problem) => {
            problems.push(problem);
            problems.push(node.problem(format!("the rule `{name}` names no window until its `window` is fixed")));
            return None;
        }
        Ok(None) => {
            problems.push(node.problem(format!("the rule `{name}` needs a `window`: `window app-id=\"…\"`")));
            return None;
        }
    };
    Some(Rule { name, window, settings })
}

/// The node a reader of one setting found; a setting written twice is a problem and keeps the value it would have had.
fn found<'a>(result: Result<Option<&'a Node>, Problem>, problems: &mut Vec<Problem>) -> Option<&'a Node> {
    result.unwrap_or_else(|problem| {
        problems.push(problem);
        None
    })
}

/// `base` with the settings `get` finds over it; each mistake goes to `problems` and keeps the value of `base`.
fn settings<'a>(
    get: impl Fn(&str) -> Result<Option<&'a Node>, Problem>,
    base: Settings,
    problems: &mut Vec<Problem>,
) -> Settings {
    let mut settings = base;
    if let Some(node) = found(get("radius"), problems) {
        keep(&mut settings.radius, number(node, 0.0, MAX_RADIUS), problems);
    }
    if let Some(node) = found(get("passes"), problems) {
        let passes = whole(
            node,
            |passes| (1..=i64::from(MAX_PASSES)).contains(&passes),
            || format!("a whole number from 1 to {MAX_PASSES}"),
        );
        keep(&mut settings.passes, passes, problems);
    }
    if let Some(node) = found(get("downscale"), problems) {
        let downscale = whole(
            node,
            |scale| DOWNSCALES.iter().any(|known| i64::from(*known) == scale),
            || {
                let known: Vec<String> = DOWNSCALES.iter().map(u32::to_string).collect();
                format!("one of {}", known.join(", "))
            },
        );
        keep(&mut settings.downscale, downscale, problems);
    }
    if let Some(node) = found(get("noise"), problems) {
        keep(&mut settings.noise, number(node, 0.0, 1.0), problems);
    }
    if let Some(node) = found(get("tint"), problems) {
        keep(&mut settings.tint, tint(node), problems);
    }
    if let Some(node) = found(get("grade"), problems) {
        match grade(node) {
            Ok([saturation, brightness, contrast]) => {
                settings.saturation = saturation;
                settings.brightness = brightness;
                settings.contrast = contrast;
            }
            Err(problem) => problems.push(problem),
        }
    }
    settings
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
        assert!(config.rules.is_empty());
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
    fn the_window_of_a_rule_is_a_match_in_either_form() {
        let (props, problems) =
            read_text("    rule \"t\" {\n        window app-id-regex=\"^(foot|kitty)$\" type=\"normal\"\n    }\n");
        assert!(problems.is_empty(), "{problems:?}");
        let (children, problems) = read_text(
            "    rule \"t\" {\n        window {\n            app-id-regex \"^(foot|kitty)$\"\n            type \"normal\"\n        }\n    }\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        for config in [props, children] {
            assert_eq!(config.rules.len(), 1);
            assert_eq!(config.rules[0].name, "t");
            let test = &config.rules[0].window;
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
    fn two_named_rules_both_apply_each_with_its_settings_over_the_block() {
        let (config, problems) = read_text(
            "    radius 12\n    noise 0.1\n    rule \"terminals\" {\n        window app-id=\"foot\"\n        radius 8\n    }\n    rule \"menus\" {\n        window app-id=\"wofi\"\n        noise 0.5\n    }\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(config.rules.len(), 2, "neither rule replaces the other");
        let foot = config.rule_for(&app("foot")).expect("foot is matched");
        let wofi = config.rule_for(&app("wofi")).expect("wofi is matched");
        assert_eq!(config.rules[foot].name, "terminals");
        assert_eq!(config.rules[wofi].name, "menus");
        assert_eq!(
            config.rules[foot].settings,
            Settings {
                radius: 8.0,
                noise: 0.1,
                ..Settings::default()
            }
        );
        assert_eq!(
            config.rules[wofi].settings,
            Settings {
                radius: 12.0,
                noise: 0.5,
                ..Settings::default()
            }
        );
        assert_eq!(config.rule_for(&app("firefox")), None);
    }

    #[test]
    fn the_last_rule_that_matches_a_window_wins() {
        let (config, problems) = read_text(
            "    rule \"terminals\" {\n        window app-id-regex=\"^(foot|kitty)$\"\n        radius 4\n    }\n    rule \"foot\" {\n        window app-id=\"foot\"\n        radius 20\n    }\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        let foot = config.rule_for(&app("foot")).expect("foot is matched");
        let kitty = config.rule_for(&app("kitty")).expect("kitty is matched");
        assert_eq!(config.rules[foot].settings.radius, 20.0);
        assert_eq!(config.rules[kitty].settings.radius, 4.0);
    }

    #[test]
    fn a_setting_written_twice_in_one_file_is_a_problem_with_both_lines_and_keeps_its_value() {
        // One file writes `radius` twice: one of the two is a mistake, and neither is taken (a later file that writes it again
        // replaces it in the merge of `config.kdl` instead). The same in a rule, where the rule keeps the block's value.
        let (config, problems) = read_text(
            "    radius 4\n    radius 8\n    rule \"r\" {\n        window app-id=\"foot\"\n        passes 2\n        passes 4\n    }\n",
        );
        assert_eq!(
            problems,
            [
                "config.kdl:3: `radius` of this plugin's section is written twice, at config.kdl:2 and config.kdl:3; write it once",
                "config.kdl:7: `passes` of `rule` is written twice, at config.kdl:6 and config.kdl:7; write it once",
            ]
        );
        assert_eq!(config.settings.radius, Settings::default().radius);
        assert_eq!(config.rules[0].settings.passes, Settings::default().passes);
    }

    #[test]
    fn a_mistake_names_its_line_and_keeps_the_value_or_leaves_the_rule_out() {
        let (config, problems) = read_text(concat!(
            "    radius 500\n    passes 0\n    downscale 3\n    tint red=1 green=1 blue=1\n    grade {\n        saturation 3\n    }\n",
            "    radius-x 1\n    window app-id=\"foot\"\n",
            "    rule \"bad\" {\n        window colour=\"red\"\n    }\n",
            "    rule \"empty\" {\n        radius 5\n    }\n",
            "    rule \"kept\" {\n        window app-id=\"foot\"\n        radius 500\n        speed 1\n    }\n",
        ));
        assert_eq!(
            config.settings,
            Settings::default(),
            "every setting with a mistake keeps its default"
        );
        assert_eq!(
            config.rules.len(),
            1,
            "a rule with no window is left out: {:?}",
            config.rules
        );
        assert_eq!(config.rules[0].name, "kept");
        assert_eq!(
            config.rules[0].settings,
            Settings::default(),
            "a rule's mistake keeps the block's value"
        );
        let expected = [
            ("config.kdl:9:", "`radius-x`"),
            ("config.kdl:10:", "`window` goes in a rule"),
            ("config.kdl:2:", "`radius` takes a number from 0 to 100, not 500"),
            ("config.kdl:3:", "`passes` takes a whole number from 1 to 8, not 0"),
            ("config.kdl:4:", "`downscale` takes one of 1, 2, 4, 8, 16, 32, not 3"),
            ("config.kdl:5:", "`tint` needs `alpha`"),
            (
                "config.kdl:7:",
                "`saturation` of `grade` takes a number from 0 to 2, not 3",
            ),
            ("config.kdl:12:", "`colour` is not something a match tests"),
            (
                "config.kdl:11:",
                "the rule `bad` names no window until its `window` is fixed",
            ),
            ("config.kdl:14:", "the rule `empty` needs a `window`"),
            ("config.kdl:20:", "`speed`"),
            ("config.kdl:19:", "`radius` takes a number from 0 to 100, not 500"),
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
