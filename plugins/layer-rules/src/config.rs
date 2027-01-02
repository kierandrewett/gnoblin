//! The plugin's block of `config.kdl`, as the core gives it (`g.config()`, `g.on_config`), turned into [`Rule`]s. Every mistake is
//! a [`Problem`] with the file and line it was written on; a rule with a mistake is left out, the others are used.

use gnoblin::config::{Block, Node, Problem, Value};
use regex::Regex;

/// The name of the block, the plugin's name.
pub(crate) const SECTION: &str = "layer-rules";

/// The layers a layer surface can ask for.
const LAYERS: &[&str] = &["background", "bottom", "top", "overlay"];

/// One `rule "name" { … }`: the surfaces it is for and what they get while they match.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rule {
    pub(crate) name: String,
    pub(crate) test: Test,
    pub(crate) look: Look,
}

/// What a rule gives a surface. A key the rule does not write is `None`, and leaves the key to an earlier rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Look {
    /// The `blur` plugin's blur behind the surface.
    pub(crate) blur: Option<bool>,
    /// Blur only where the surface is more opaque than this, 0 to 1.
    pub(crate) ignore_alpha: Option<f64>,
    pub(crate) opacity: Option<f64>,
    pub(crate) corner_radius: Option<f64>,
    /// The pointer passes through the surface to what is under it.
    pub(crate) no_input: Option<bool>,
}

impl Look {
    /// This look with every key `later` writes replaced by its value: the later rule decides.
    pub(crate) fn then(self, later: &Look) -> Look {
        Look {
            blur: later.blur.or(self.blur),
            ignore_alpha: later.ignore_alpha.or(self.ignore_alpha),
            opacity: later.opacity.or(self.opacity),
            corner_radius: later.corner_radius.or(self.corner_radius),
            no_input: later.no_input.or(self.no_input),
        }
    }
}

/// A test of one text: equal to a string, or found by a regular expression.
#[derive(Clone, Debug)]
pub(crate) enum Text {
    Exact(String),
    Regex(Regex),
}

impl Text {
    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(want) => want == text,
            Self::Regex(regex) => regex.is_match(text),
        }
    }
}

/// The tests of a rule's `match`: a surface matches when every test given holds. A match with none matches every surface.
#[derive(Clone, Debug, Default)]
pub(crate) struct Test {
    pub(crate) namespace: Option<Text>,
    pub(crate) layer: Option<String>,
}

impl Test {
    /// Whether the layer surface of `namespace` on `layer` passes every test.
    pub(crate) fn matches(&self, namespace: &str, layer: &str) -> bool {
        self.namespace.as_ref().is_none_or(|test| test.matches(namespace))
            && self.layer.as_ref().is_none_or(|want| want == layer)
    }
}

/// The rules of the block, in the order written, and the mistakes, each with its place.
pub(crate) fn rules_of(block: &Block) -> (Vec<Rule>, Vec<Problem>) {
    let mut errors = Vec::new();
    let mut rules = Vec::new();
    for node in block.nodes() {
        if node.name() != "rule" {
            errors.push(node.problem(format!(
                "`{}` is not a key of `{SECTION}`; write each rule as `rule \"name\" {{ … }}`",
                node.name()
            )));
            continue;
        }
        let before = errors.len();
        match rule(node, &mut errors) {
            Some(rule) if errors.len() == before => rules.push(rule),
            _ => {
                let name = node.arg(0).and_then(Value::as_str).unwrap_or("");
                errors.push(node.problem(format!("the rule `{name}` is left out until it is fixed")));
            }
        }
    }
    (rules, errors)
}

/// One rule; its mistakes go to `errors`. A rule is used whole or not at all.
fn rule(node: &Node, errors: &mut Vec<Problem>) -> Option<Rule> {
    let Some(name) = node.arg(0).and_then(Value::as_str) else {
        errors.push(node.problem("a rule is a named block: `rule \"name\" { … }`".to_owned()));
        return None;
    };
    if !node.has_block() || node.args().len() > 1 || !node.props().is_empty() {
        errors.push(node.problem("a rule is a named block: `rule \"name\" { … }`".to_owned()));
        return None;
    }
    let mut rule = Rule {
        name: name.to_owned(),
        ..Rule::default()
    };
    let mut read: Vec<&str> = Vec::new();
    for child in node.children() {
        // Each key of a rule is one setting: written twice in one place, it is a mistake with both lines (`Node::child`).
        if read.contains(&child.name()) {
            continue;
        }
        read.push(child.name());
        if let Err(problem) = node.child(child.name()).and_then(|_| key(&mut rule, child)) {
            errors.push(problem);
        }
    }
    Some(rule)
}

/// Reads the key `node` of a rule into `rule`.
fn key(rule: &mut Rule, node: &Node) -> Result<(), Problem> {
    let look = &mut rule.look;
    match node.name() {
        "match" => rule.test = test(node)?,
        "blur" => look.blur = Some(flag(node, one(node)?)?),
        "ignore-alpha" => look.ignore_alpha = Some(number(node, one(node)?, 0.0, 1.0)?),
        "opacity" => look.opacity = Some(number(node, one(node)?, 0.0, 1.0)?),
        "corner-radius" => look.corner_radius = Some(number(node, one(node)?, 0.0, f64::MAX)?),
        "no-input" => look.no_input = Some(flag(node, one(node)?)?),
        other => return Err(node.problem(format!("`{other}` is not a key of a layer rule"))),
    }
    Ok(())
}

/// The tests of `match`: its properties (`match namespace="waybar"`), its children (`match { namespace "waybar" }`), or both.
fn test(node: &Node) -> Result<Test, Problem> {
    if !node.args().is_empty() || (node.props().is_empty() && node.children().is_empty()) {
        return Err(node.problem(
            "`match` takes tests: `match namespace=\"waybar\" layer=\"top\"` or `match { namespace-regex \"^bar\" }`"
                .to_owned(),
        ));
    }
    let mut test = Test::default();
    for (key, value) in node.props() {
        read_test(&mut test, node, key, value)?;
    }
    for child in node.children() {
        read_test(&mut test, child, child.name(), one(child)?)?;
    }
    Ok(test)
}

/// Reads the test `key` = `value`, written at `node`.
fn read_test(test: &mut Test, node: &Node, key: &str, value: &Value) -> Result<(), Problem> {
    let twice = |field: &str| node.problem(format!("`{field}` is tested twice: write it once"));
    match key {
        "namespace" | "namespace-regex" => {
            if test.namespace.is_some() {
                return Err(twice("namespace"));
            }
            let text = text(node, key, value)?;
            test.namespace = Some(if key == "namespace" {
                Text::Exact(text.to_owned())
            } else {
                Text::Regex(
                    Regex::new(text)
                        .map_err(|error| node.problem(format!("`{key}` is not a regular expression: {error}")))?,
                )
            });
        }
        "layer" => {
            if test.layer.is_some() {
                return Err(twice("layer"));
            }
            let found = text(node, key, value)?;
            if !LAYERS.contains(&found) {
                return Err(node.problem(format!("`layer`: expected one of {}, got {found:?}", LAYERS.join(", "))));
            }
            test.layer = Some(found.to_owned());
        }
        _ => {
            return Err(node.problem(format!(
                "`{key}` is not something a layer rule's match tests; it tests `namespace`, `namespace-regex` and `layer`"
            )));
        }
    }
    Ok(())
}

/// The one value of a key that takes one: `opacity 0.5`.
fn one(node: &Node) -> Result<&Value, Problem> {
    match node.args() {
        [value] if node.props().is_empty() && !node.has_block() => Ok(value),
        _ => Err(node.problem(format!("`{}` takes one value", node.name()))),
    }
}

fn flag(node: &Node, value: &Value) -> Result<bool, Problem> {
    value.as_bool().ok_or_else(|| {
        node.problem(format!(
            "`{}`: expected true or false, got {}",
            node.name(),
            value.kind()
        ))
    })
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
        Some(number) if max == f64::MAX => {
            Err(node.problem(format!("`{key}`: expected a number of at least {min}, got {number}")))
        }
        Some(number) => Err(node.problem(format!("`{key}`: expected a number from {min} to {max}, got {number}"))),
        None => Err(node.problem(format!("`{key}`: expected a number, got {}", value.kind()))),
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The rules and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin. Each call reads from
    /// a directory of its own, so tests that run in parallel never share or remove one another's file.
    fn read_text(text: &str) -> (Vec<Rule>, Vec<String>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("layer-rules-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads");
        let section = sections
            .iter()
            .find(|section| section.name == SECTION)
            .expect("the block");
        let block = Block::from_records(&section.block).expect("the records");
        let (rules, errors) = rules_of(&block);
        (rules, errors.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn every_key_of_a_rule_is_read_in_both_forms_of_match() {
        let (rules, errors) = read_text(
            r#"layer-rules {
    rule "bar" {
        match namespace="waybar" layer="top"
        blur true
        ignore-alpha 0.3
        opacity 0.8
        corner-radius 12
        no-input true
    }
    rule "launchers" {
        match {
            namespace-regex "^(wofi|fuzzel)$"
        }
        opacity 0.95
    }
}
"#,
        );
        assert_eq!(errors, Vec::<String>::new());
        let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, ["bar", "launchers"]);
        assert_eq!(
            rules[0].look,
            Look {
                blur: Some(true),
                ignore_alpha: Some(0.3),
                opacity: Some(0.8),
                corner_radius: Some(12.0),
                no_input: Some(true),
            }
        );
        assert!(rules[0].test.matches("waybar", "top"));
        assert!(!rules[0].test.matches("waybar", "overlay"));
        assert!(!rules[0].test.matches("waybar-2", "top"));
        assert!(rules[1].test.matches("fuzzel", "overlay"));
        assert!(!rules[1].test.matches("fuzzel-x", "overlay"));
        assert_eq!(rules[1].look.opacity, Some(0.95));
        assert_eq!(rules[1].look.blur, None);
    }

    #[test]
    fn a_later_rule_decides_the_keys_it_writes_and_leaves_the_others() {
        let earlier = Look {
            blur: Some(true),
            opacity: Some(0.5),
            ..Look::default()
        };
        let later = Look {
            opacity: Some(0.9),
            no_input: Some(true),
            ..Look::default()
        };
        assert_eq!(
            earlier.then(&later),
            Look {
                blur: Some(true),
                opacity: Some(0.9),
                no_input: Some(true),
                ..Look::default()
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_with_its_line_and_leaves_its_rule_out() {
        let (rules, errors) = read_text(
            r#"layer-rules {
    rule "good" {
        match layer="overlay"
        opacity 0.5
    }
    rule "bad" {
        match layer="middle"
        opacity 2
        blur "yes"
        shadow true
    }
    tint 1
}
"#,
        );
        let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, ["good"]);
        assert_eq!(errors.len(), 6, "{errors:#?}");
        assert!(
            errors[0].contains("config.kdl:7")
                && errors[0].contains("`layer`: expected one of background, bottom, top, overlay"),
            "{errors:#?}"
        );
        assert!(
            errors[1].contains("config.kdl:8") && errors[1].contains("expected a number from 0 to 1, got 2"),
            "{errors:#?}"
        );
        assert!(
            errors[2].contains("config.kdl:9") && errors[2].contains("`blur`: expected true or false"),
            "{errors:#?}"
        );
        assert!(
            errors[3].contains("config.kdl:10") && errors[3].contains("`shadow` is not a key of a layer rule"),
            "{errors:#?}"
        );
        assert!(
            errors[4].contains("config.kdl:6") && errors[4].contains("the rule `bad` is left out"),
            "{errors:#?}"
        );
        assert!(
            errors[5].contains("config.kdl:12") && errors[5].contains("`tint` is not a key of `layer-rules`"),
            "{errors:#?}"
        );
    }

    #[test]
    fn a_bad_regex_an_unknown_test_and_a_test_written_twice_are_reported() {
        let (rules, errors) = read_text(
            r#"layer-rules {
    rule "regex" {
        match namespace-regex="("
    }
    rule "unknown" {
        match app-id="foot"
    }
    rule "twice" {
        match namespace="a" namespace-regex="^b"
    }
}
"#,
        );
        assert!(rules.is_empty());
        assert!(
            errors[0].contains("config.kdl:3") && errors[0].contains("`namespace-regex` is not a regular expression"),
            "{errors:#?}"
        );
        assert!(
            errors[2].contains("config.kdl:6")
                && errors[2].contains("`app-id` is not something a layer rule's match tests"),
            "{errors:#?}"
        );
        assert!(
            errors[4].contains("config.kdl:9") && errors[4].contains("`namespace` is tested twice"),
            "{errors:#?}"
        );
    }

    #[test]
    fn a_key_written_twice_in_a_rule_is_reported_with_both_lines_and_the_rule_left_out() {
        let (rules, errors) = read_text(
            r#"layer-rules {
    rule "bar" {
        match namespace="waybar"
        opacity 0.5
        opacity 0.7
    }
}
"#,
        );
        assert!(rules.is_empty());
        assert!(
            errors[0].contains("config.kdl:4") && errors[0].contains("config.kdl:5"),
            "{errors:#?}"
        );
        assert!(errors[1].contains("the rule `bar` is left out"), "{errors:#?}");
    }
}
