//! The plugin's block of `config.kdl`, as the core gives it (`g.config()`, `g.on_config`), turned into [`Profile`]s. Every mistake
//! is a [`Problem`] with the file and line it was written on; a profile with a mistake is left out, the others are used.

use gnoblin::config::{Block, Node, Problem, Value};

/// The name of the block, the plugin's name.
pub(crate) const SECTION: &str = "output-profiles";

/// The words of `transform`, as the `output` section of `config.kdl` writes them.
pub(crate) const TRANSFORMS: &[&str] = &[
    "normal",
    "rotate-90",
    "rotate-180",
    "rotate-270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

/// One `profile "name" { … }`: the outputs it is for, each with its settings. It applies when the connected outputs are exactly
/// its outputs.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Profile {
    pub(crate) name: String,
    pub(crate) outputs: Vec<Entry>,
}

/// One `output` of a profile: which monitor it is, and what it is set to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Entry {
    pub(crate) test: Test,
    pub(crate) settings: Settings,
}

/// Which monitor an entry is: every test given must hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Test {
    pub(crate) connector: Option<String>,
    pub(crate) make: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) serial: Option<String>,
}

/// What a monitor says it is, to test an entry against.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub(crate) connector: String,
    pub(crate) make: String,
    pub(crate) model: String,
    pub(crate) serial: String,
}

impl Test {
    /// Whether the monitor of `facts` passes every test.
    pub(crate) fn matches(&self, facts: &Facts) -> bool {
        let holds = |want: &Option<String>, have: &str| want.as_deref().is_none_or(|want| want == have);
        holds(&self.connector, &facts.connector)
            && holds(&self.make, &facts.make)
            && holds(&self.model, &facts.model)
            && holds(&self.serial, &facts.serial)
    }
}

/// The settings of an entry; a key left out keeps the output's value.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    pub(crate) mode: Option<String>,
    pub(crate) scale: Option<f64>,
    pub(crate) supersample: Option<f64>,
    /// One of [`TRANSFORMS`].
    pub(crate) transform: Option<String>,
    pub(crate) position: Option<(i64, i64)>,
    pub(crate) enabled: Option<bool>,
    /// The connector of the output to show a copy of; empty for none.
    pub(crate) mirror_of: Option<String>,
}

impl Profile {
    /// Which connected output each entry is, as an index into `connected` for each entry in order, when the connected outputs
    /// are exactly the profile's: as many as it has entries, and each entry matched by one output of its own. The first
    /// assignment found in entry order wins.
    pub(crate) fn assign(&self, connected: &[Facts]) -> Option<Vec<usize>> {
        if self.outputs.len() != connected.len() {
            return None;
        }
        let mut taken = vec![false; connected.len()];
        let mut chosen = Vec::with_capacity(self.outputs.len());
        assign_from(&self.outputs, connected, &mut taken, &mut chosen).then_some(chosen)
    }
}

/// Gives the entries from `chosen.len()` on an output each that no earlier entry took, backtracking when one has none.
fn assign_from(entries: &[Entry], connected: &[Facts], taken: &mut [bool], chosen: &mut Vec<usize>) -> bool {
    let Some(entry) = entries.get(chosen.len()) else {
        return true;
    };
    for (at, facts) in connected.iter().enumerate() {
        if taken[at] || !entry.test.matches(facts) {
            continue;
        }
        taken[at] = true;
        chosen.push(at);
        if assign_from(entries, connected, taken, chosen) {
            return true;
        }
        chosen.pop();
        taken[at] = false;
    }
    false
}

/// The profiles of the block, in the order written, and the mistakes, each with its place.
pub(crate) fn profiles_of(block: &Block) -> (Vec<Profile>, Vec<Problem>) {
    let mut errors = Vec::new();
    let mut profiles = Vec::new();
    for node in block.nodes() {
        if node.name() != "profile" {
            errors.push(node.problem(format!(
                "`{}` is not a key of `{SECTION}`; write each profile as `profile \"name\" {{ output \"DP-1\" {{ … }} }}`",
                node.name()
            )));
            continue;
        }
        let before = errors.len();
        match profile(node, &mut errors) {
            Some(profile) if errors.len() == before => profiles.push(profile),
            _ => {
                let name = node.arg(0).and_then(Value::as_str).unwrap_or("");
                errors.push(node.problem(format!("the profile `{name}` is left out until it is fixed")));
            }
        }
    }
    (profiles, errors)
}

/// One profile; its mistakes go to `errors`. A profile is used whole or not at all.
fn profile(node: &Node, errors: &mut Vec<Problem>) -> Option<Profile> {
    let name = match (node.args(), node.has_block() && node.props().is_empty()) {
        ([name], true) => name.as_str(),
        _ => None,
    };
    let Some(name) = name else {
        errors
            .push(node.problem("a profile is a named block: `profile \"name\" { output \"DP-1\" { … } }`".to_owned()));
        return None;
    };
    let mut outputs = Vec::new();
    for child in node.children() {
        if child.name() != "output" {
            errors.push(child.problem(format!(
                "`{}` is not a key of a profile; a profile holds `output` entries",
                child.name()
            )));
            continue;
        }
        match entry(child) {
            Ok(entry) => outputs.push(entry),
            Err(problem) => errors.push(problem),
        }
    }
    if outputs.is_empty() {
        errors.push(node.problem(format!("the profile `{name}` names no output")));
        return None;
    }
    Some(Profile {
        name: name.to_owned(),
        outputs,
    })
}

/// One `output` entry: `output "DP-1" { … }`, or a monitor named by what it reports, as properties of an entry with no block
/// (`output make="…" model="…"`) or as children beside its settings (`output { make "…"; model "…"; scale 1.5 }`): the loader
/// takes no properties on a block.
fn entry(node: &Node) -> Result<Entry, Problem> {
    let mut test = Test::default();
    match node.args() {
        [] => {}
        [connector] => test.connector = Some(text(node, "output", connector)?.to_owned()),
        _ => return Err(node.problem("`output` takes one connector: `output \"DP-1\"`".to_owned())),
    }
    for (key, value) in node.props() {
        if !matches!(key.as_str(), "make" | "model" | "serial") {
            return Err(node.problem(format!(
                "`{key}` is not something an output is matched by; write `make`, `model` or `serial`"
            )));
        }
        match_key(&mut test, node, key, value)?;
    }
    let mut settings = Settings::default();
    let mut read: Vec<&str> = Vec::new();
    for child in node.children() {
        // Each key is written once: twice in one place is a mistake with both lines (`Node::child`).
        if read.contains(&child.name()) {
            continue;
        }
        read.push(child.name());
        node.child(child.name())?;
        if matches!(child.name(), "make" | "model" | "serial") {
            match_key(&mut test, child, child.name(), one(child)?)?;
        } else {
            setting(&mut settings, child)?;
        }
    }
    if test == Test::default() {
        return Err(node.problem(
            "an output is named by its connector (`output \"DP-1\"`) or its monitor (`output { make \"…\" model \"…\" }`)"
                .to_owned(),
        ));
    }
    Ok(Entry { test, settings })
}

/// Reads the test `key` (`make`, `model` or `serial`) = `value`, written at `node`.
fn match_key(test: &mut Test, node: &Node, key: &str, value: &Value) -> Result<(), Problem> {
    let slot = match key {
        "make" => &mut test.make,
        "model" => &mut test.model,
        _ => &mut test.serial,
    };
    if slot.is_some() {
        return Err(node.problem(format!("`{key}` is written twice")));
    }
    *slot = Some(text(node, key, value)?.to_owned());
    Ok(())
}

/// Reads the setting `node` of an entry into `settings`.
fn setting(settings: &mut Settings, node: &Node) -> Result<(), Problem> {
    match node.name() {
        "mode" => {
            let mode = text(node, "mode", one(node)?)?;
            if mode != "preferred" && !is_mode(mode) {
                return Err(node.problem(format!(
                    "`mode`: expected `preferred`, WIDTHxHEIGHT or WIDTHxHEIGHT@HERTZ, got {mode:?}"
                )));
            }
            settings.mode = Some(mode.to_owned());
        }
        "scale" => settings.scale = Some(number(node, one(node)?, 0.5, 4.0)?),
        "supersample" => settings.supersample = Some(number(node, one(node)?, 1.0, 16.0)?),
        "transform" => {
            let found = text(node, "transform", one(node)?)?;
            if !TRANSFORMS.contains(&found) {
                return Err(node.problem(format!(
                    "`transform`: expected one of {}, got {found:?}",
                    TRANSFORMS.join(", ")
                )));
            }
            settings.transform = Some(found.to_owned());
        }
        "position" => {
            let whole = |key: &str| {
                node.prop(key).and_then(Value::as_int).ok_or_else(|| {
                    node.problem("`position` takes whole numbers `x` and `y`: `position x=0 y=0`".to_owned())
                })
            };
            if !node.args().is_empty() || node.has_block() || node.props().len() != 2 {
                return Err(node.problem("`position` takes whole numbers `x` and `y`: `position x=0 y=0`".to_owned()));
            }
            settings.position = Some((whole("x")?, whole("y")?));
        }
        "enabled" => {
            let value = one(node)?;
            settings.enabled = Some(
                value
                    .as_bool()
                    .ok_or_else(|| node.problem(format!("`enabled`: expected true or false, got {}", value.kind())))?,
            );
        }
        "mirror-of" => settings.mirror_of = Some(text(node, "mirror-of", one(node)?)?.to_owned()),
        other => return Err(node.problem(format!("`{other}` is not a setting of an output"))),
    }
    Ok(())
}

/// Whether `mode` is `WIDTHxHEIGHT` or `WIDTHxHEIGHT@HERTZ`.
fn is_mode(mode: &str) -> bool {
    let (size, rate) = match mode.split_once('@') {
        Some((size, rate)) => (size, Some(rate)),
        None => (mode, None),
    };
    let whole = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    size.split_once('x')
        .is_some_and(|(width, height)| whole(width) && whole(height))
        && rate.is_none_or(|rate| rate.parse::<f64>().is_ok_and(|rate| rate > 0.0))
}

/// The one value of a key that takes one: `scale 1.5`.
fn one(node: &Node) -> Result<&Value, Problem> {
    match node.args() {
        [value] if node.props().is_empty() && !node.has_block() => Ok(value),
        _ => Err(node.problem(format!("`{}` takes one value", node.name()))),
    }
}

fn text<'v>(node: &Node, key: &str, value: &'v Value) -> Result<&'v str, Problem> {
    value
        .as_str()
        .ok_or_else(|| node.problem(format!("`{key}`: expected a string, got {}", value.kind())))
}

fn number(node: &Node, value: &Value, min: f64, max: f64) -> Result<f64, Problem> {
    let key = node.name();
    match value.as_float() {
        Some(number) if number.is_finite() && (min..=max).contains(&number) => Ok(number),
        Some(number) => Err(node.problem(format!("`{key}`: expected a number from {min} to {max}, got {number}"))),
        None => Err(node.problem(format!("`{key}`: expected a number, got {}", value.kind()))),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The profiles and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin. Each read has a
    /// directory of its own: tests run at once, and two may read the same text.
    fn read_text(text: &str) -> (Vec<Profile>, Vec<String>) {
        static READS: AtomicUsize = AtomicUsize::new(0);
        let read = READS.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("output-profiles-{}-{read}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        assert!(!loaded.nodes.is_empty(), "the file loads: {:?}", loaded.diagnostics);
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads");
        let section = sections
            .iter()
            .find(|section| section.name == SECTION)
            .expect("the block");
        let block = Block::from_records(&section.block).expect("the records");
        let (profiles, errors) = profiles_of(&block);
        (profiles, errors.iter().map(ToString::to_string).collect())
    }

    fn facts(connector: &str, make: &str, model: &str, serial: &str) -> Facts {
        Facts {
            connector: connector.to_owned(),
            make: make.to_owned(),
            model: model.to_owned(),
            serial: serial.to_owned(),
        }
    }

    const DOCKED: &str = r#"output-profiles {
    profile "docked" {
        output "eDP-1" {
            enabled false
        }
        output {
            make "Dell Inc."
            model "DELL U2720Q"
            serial "ABC123"
            mode "3840x2160@60"
            scale 1.5
            supersample 2
            transform "rotate-90"
            position x=0 y=0
        }
    }
    profile "laptop" {
        output "eDP-1" {
            scale 1.25
            mirror-of ""
        }
    }
    profile "any-two" {
        output "eDP-1"
        output make="Dell Inc."
    }
}
"#;

    #[test]
    fn every_setting_of_an_output_is_read() {
        let (profiles, errors) = read_text(DOCKED);
        assert_eq!(errors, Vec::<String>::new());
        let names: Vec<&str> = profiles.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(names, ["docked", "laptop", "any-two"]);
        let docked = &profiles[0];
        assert_eq!(docked.outputs[0].test.connector.as_deref(), Some("eDP-1"));
        assert_eq!(docked.outputs[0].settings.enabled, Some(false));
        assert_eq!(
            docked.outputs[1],
            Entry {
                test: Test {
                    connector: None,
                    make: Some("Dell Inc.".to_owned()),
                    model: Some("DELL U2720Q".to_owned()),
                    serial: Some("ABC123".to_owned()),
                },
                settings: Settings {
                    mode: Some("3840x2160@60".to_owned()),
                    scale: Some(1.5),
                    supersample: Some(2.0),
                    transform: Some("rotate-90".to_owned()),
                    position: Some((0, 0)),
                    enabled: None,
                    mirror_of: None,
                },
            }
        );
        assert_eq!(profiles[1].outputs[0].settings.mirror_of.as_deref(), Some(""));
        assert_eq!(profiles[2].outputs[0].settings, Settings::default());
    }

    #[test]
    fn a_profile_applies_only_to_exactly_its_outputs() {
        let (profiles, _) = read_text(DOCKED);
        let laptop = facts("eDP-1", "BOE", "0x095F", "");
        let dell = facts("DP-2", "Dell Inc.", "DELL U2720Q", "ABC123");
        let other_dell = facts("DP-3", "Dell Inc.", "DELL U2720Q", "XYZ");
        // The monitor is matched wherever it is plugged in; the laptop panel by its connector.
        assert_eq!(profiles[0].assign(&[dell.clone(), laptop.clone()]), Some(vec![1, 0]));
        assert_eq!(
            profiles[0].assign(&[laptop.clone(), other_dell.clone()]),
            None,
            "another serial"
        );
        assert_eq!(
            profiles[0].assign(std::slice::from_ref(&laptop)),
            None,
            "one output missing"
        );
        assert_eq!(
            profiles[0].assign(&[laptop.clone(), dell.clone(), other_dell.clone()]),
            None,
            "one output more than the profile"
        );
        assert_eq!(profiles[1].assign(std::slice::from_ref(&laptop)), Some(vec![0]));
        assert_eq!(profiles[1].assign(&[laptop.clone(), dell.clone()]), None);
        assert_eq!(profiles[2].assign(&[other_dell, laptop]), Some(vec![1, 0]));
    }

    #[test]
    fn an_entry_that_could_take_either_output_leaves_the_other_to_the_entry_that_needs_it() {
        let (profiles, errors) = read_text(
            r#"output-profiles {
    profile "two" {
        output make="Dell Inc."
        output make="Dell Inc." serial="B"
    }
}
"#,
        );
        assert_eq!(errors, Vec::<String>::new());
        let a = facts("DP-1", "Dell Inc.", "U", "A");
        let b = facts("DP-2", "Dell Inc.", "U", "B");
        assert_eq!(profiles[0].assign(&[b, a]), Some(vec![1, 0]));
    }

    #[test]
    fn a_mistake_is_reported_with_its_line_and_leaves_its_profile_out() {
        let (profiles, errors) = read_text(
            r#"output-profiles {
    profile "good" {
        output "eDP-1" {
            scale 2
        }
    }
    profile "bad" {
        output "DP-1" {
            scale 9
            transform "sideways"
            mode "big"
            position x=1
            refresh 60
        }
        output colour="red"
        output
        monitor "x"
    }
    profile "empty" {
    }
    scale 2
}
"#,
        );
        let names: Vec<&str> = profiles.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(names, ["good"]);
        let at = |line: usize, text: &str| {
            errors
                .iter()
                .any(|error| error.contains(&format!("config.kdl:{line}:")) && error.contains(text))
        };
        assert!(at(9, "`scale`: expected a number from 0.5 to 4, got 9"), "{errors:#?}");
        assert!(
            at(15, "`colour` is not something an output is matched by"),
            "{errors:#?}"
        );
        assert!(at(16, "an output is named by its connector"), "{errors:#?}");
        assert!(at(17, "`monitor` is not a key of a profile"), "{errors:#?}");
        assert!(at(7, "the profile `bad` is left out"), "{errors:#?}");
        assert!(at(19, "the profile `empty` names no output"), "{errors:#?}");
        assert!(at(21, "`scale` is not a key of `output-profiles`"), "{errors:#?}");
        // An entry stops at its first mistake: `transform`, `mode`, `position` and `refresh` wait for the scale to be fixed.
        let (_, errors) = read_text(
            "output-profiles {\n    profile \"p\" {\n        output \"DP-1\" {\n            transform \"sideways\"\n        }\n        output \"DP-2\" {\n            mode \"big\"\n        }\n        output \"DP-3\" {\n            position x=1\n        }\n        output \"DP-4\" {\n            refresh 60\n        }\n        output \"DP-5\" {\n            scale 1\n            scale 2\n        }\n    }\n}\n",
        );
        let at = |line: usize, text: &str| {
            errors
                .iter()
                .any(|error| error.contains(&format!("config.kdl:{line}:")) && error.contains(text))
        };
        assert!(at(4, "`transform`: expected one of normal, rotate-90"), "{errors:#?}");
        assert!(
            at(
                7,
                "`mode`: expected `preferred`, WIDTHxHEIGHT or WIDTHxHEIGHT@HERTZ, got \"big\""
            ),
            "{errors:#?}"
        );
        assert!(at(10, "`position` takes whole numbers `x` and `y`"), "{errors:#?}");
        assert!(at(13, "`refresh` is not a setting of an output"), "{errors:#?}");
        assert!(at(17, "config.kdl:16 and config.kdl:17"), "{errors:#?}");
    }

    #[test]
    fn a_mode_is_preferred_or_a_size_with_an_optional_rate() {
        for good in ["1920x1080", "3440x1440@144", "1280x800@59.94"] {
            assert!(is_mode(good), "{good}");
        }
        for bad in [
            "1920",
            "x1080",
            "1920x",
            "1920x1080@",
            "1920x1080@0",
            "a1920x1080",
            "1920 x 1080",
        ] {
            assert!(!is_mode(bad), "{bad}");
        }
    }
}
