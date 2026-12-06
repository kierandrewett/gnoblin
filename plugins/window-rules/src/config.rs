//! The plugin's block of `config.kdl`, as the core gives it (`g.config()`, `g.on_config`), turned into [`Rule`]s. Every mistake is
//! a [`Problem`] with the file and line it was written on; a rule with a mistake is left out, the others are used.

use gnoblin::config::{Block, Node, Problem, Value};
use regex::Regex;

use crate::rules::{Border, IdleInhibit, Length, Match, OnOpen, Rule, Shadow, Text, WhileMatched};

/// The name of the block, the plugin's name.
pub(crate) const SECTION: &str = "window-rules";

/// The rules of the block, in the order written, and the mistakes, each with its place.
pub(crate) fn rules_of(block: &Block) -> (Vec<Rule>, Vec<Problem>) {
    let mut reader = Reader { errors: Vec::new() };
    let mut rules = Vec::new();
    for node in block.nodes() {
        if node.name() != "rule" {
            reader.error(
                node,
                format!(
                    "`{}` is not a key of `{SECTION}`; write each rule as `rule \"name\" {{ … }}`",
                    node.name()
                ),
            );
            continue;
        }
        if let Some(rule) = reader.rule(node) {
            rules.push(rule);
        }
    }
    (rules, reader.errors)
}

/// Reads values and keeps the mistakes, each with the place it was written.
struct Reader {
    errors: Vec<Problem>,
}

/// The value of a key could not be used; the reason is already kept.
struct Refused;

impl Reader {
    fn error(&mut self, node: &Node, what: String) {
        self.errors.push(node.problem(what));
    }

    /// One rule, or `None` when it holds a mistake: a rule is used whole or not at all.
    fn rule(&mut self, node: &Node) -> Option<Rule> {
        let name = node.arg(0).and_then(Value::as_str).unwrap_or("").to_owned();
        if !node.has_block() || node.args().len() > 1 || !node.props().is_empty() {
            self.error(node, "a rule is a named block: `rule \"name\" { … }`".to_owned());
            return None;
        }
        let mut rule = Rule {
            name: name.clone(),
            ..Rule::default()
        };
        let before = self.errors.len();
        for child in node.children() {
            let _ = self.rule_key(&mut rule, child);
        }
        if self.errors.len() > before {
            self.error(node, format!("the rule `{name}` is left out until it is fixed"));
            return None;
        }
        Some(rule)
    }

    fn rule_key(&mut self, rule: &mut Rule, node: &Node) -> Result<(), Refused> {
        let OnOpen {
            floating,
            size,
            position,
            centre,
            workspace,
            output,
            focus,
            fullscreen,
            maximised,
        } = &mut rule.on_open;
        let WhileMatched {
            keep_above,
            sticky,
            frameless,
            idle_inhibit,
            opacity,
            corner_radius,
            background,
            border,
            shadow,
        } = &mut rule.while_matched;
        match node.name() {
            "match" => rule.test = self.test(node)?,
            "float" => *floating = Some(self.flag(node)?),
            "size" => *size = Some(self.pair(node)?),
            "position" => *position = Some(self.pair(node)?),
            "centre" => *centre = Some(self.flag(node)?),
            "workspace" => *workspace = Some(self.name(node)?),
            "output" => *output = Some(self.name(node)?),
            "focus" => *focus = Some(self.flag(node)?),
            "fullscreen" => *fullscreen = Some(self.flag(node)?),
            "maximised" => *maximised = Some(self.flag(node)?),
            "keep-above" => *keep_above = Some(self.flag(node)?),
            "sticky" => *sticky = Some(self.flag(node)?),
            "decoration" => {
                *frameless = Some(match self.word(node, &["none", "default"])? {
                    "none" => true,
                    _ => false,
                });
            }
            "idle-inhibit" => {
                *idle_inhibit = Some(match self.word(node, &["open", "focused", "fullscreen"])? {
                    "open" => IdleInhibit::Open,
                    "focused" => IdleInhibit::Focused,
                    _ => IdleInhibit::Fullscreen,
                });
            }
            "opacity" => *opacity = Some(self.number(node, 0.0, 1.0)?),
            "corner-radius" => *corner_radius = Some(self.number(node, 0.0, f64::MAX)?),
            "background" => *background = Some(self.text(node)?.to_owned()),
            "border" => {
                self.fields(node, &["width", "colour"])?;
                *border = Some(Border {
                    width: self.field_number(node, "width", 0.0)?,
                    colour: self.field_text(node, "colour")?,
                });
            }
            "shadow" => {
                self.fields(node, &["x", "y", "blur", "spread", "colour"])?;
                *shadow = Some(Shadow {
                    x: self.field_number(node, "x", f64::MIN)?,
                    y: self.field_number(node, "y", f64::MIN)?,
                    blur: self.field_number(node, "blur", 0.0)?,
                    spread: self.field_number(node, "spread", f64::MIN)?,
                    colour: self.field_text(node, "colour")?,
                });
            }
            "reapply-on-reload" => rule.reapply_on_reload = self.flag(node)?,
            other => {
                self.error(node, format!("`{other}` is not a key of a rule"));
                return Err(Refused);
            }
        }
        Ok(())
    }

    /// The tests of `match`: its properties.
    fn test(&mut self, node: &Node) -> Result<Match, Refused> {
        if node.props().is_empty() || !node.args().is_empty() || node.has_block() {
            self.error(
                node,
                "`match` takes properties: `match app-id=\"foot\" title-regex=\"^~\"`".to_owned(),
            );
            return Err(Refused);
        }
        let mut test = Match::default();
        for (key, value) in node.props() {
            let (field, regex) = match key.strip_suffix("-regex") {
                Some(field) => (field, true),
                None => (key.as_str(), false),
            };
            let slot = match field {
                "app-id" => &mut test.app_id,
                "title" => &mut test.title,
                "class" => &mut test.class,
                "instance" => &mut test.instance,
                "parent-app-id" => &mut test.parent_app_id,
                "type" if !regex => {
                    test.kind = Some(
                        self.word_of(node, key, value, &["normal", "dialog", "modal"])?
                            .to_owned(),
                    );
                    continue;
                }
                "xwayland" if !regex => {
                    test.xwayland = Some(self.flag_of(node, key, value)?);
                    continue;
                }
                "workspace" if !regex => {
                    test.workspace = Some(self.name_of(node, key, value)?);
                    continue;
                }
                "output" if !regex => {
                    test.output = Some(self.name_of(node, key, value)?);
                    continue;
                }
                _ => {
                    self.error(node, format!("`{key}` is not something `match` tests"));
                    return Err(Refused);
                }
            };
            if slot.is_some() {
                self.error(
                    node,
                    format!("`{field}` is tested twice: write `{field}` or `{field}-regex`"),
                );
                return Err(Refused);
            }
            let text = self.text_of(node, key, value)?;
            *slot = Some(if regex {
                match Regex::new(text) {
                    Ok(compiled) => Text::Regex(compiled),
                    Err(error) => {
                        self.error(node, format!("`{key}` is not a regular expression: {error}"));
                        return Err(Refused);
                    }
                }
            } else {
                Text::Exact(text.to_owned())
            });
        }
        Ok(test)
    }

    /// The one value of a key that takes one: `opacity 0.5`.
    fn one<'n>(&mut self, node: &'n Node) -> Result<&'n Value, Refused> {
        match node.args() {
            [value] if node.props().is_empty() && !node.has_block() => Ok(value),
            _ => {
                self.error(node, format!("`{}` takes one value", node.name()));
                Err(Refused)
            }
        }
    }

    fn flag(&mut self, node: &Node) -> Result<bool, Refused> {
        let value = self.one(node)?;
        self.flag_of(node, node.name(), value)
    }

    fn flag_of(&mut self, node: &Node, key: &str, value: &Value) -> Result<bool, Refused> {
        value.as_bool().ok_or_else(|| {
            self.error(node, format!("`{key}`: expected true or false, got {}", value.kind()));
            Refused
        })
    }

    fn text<'n>(&mut self, node: &'n Node) -> Result<&'n str, Refused> {
        let value = self.one(node)?;
        self.text_of(node, node.name(), value)
    }

    fn text_of<'v>(&mut self, node: &Node, key: &str, value: &'v Value) -> Result<&'v str, Refused> {
        value.as_str().ok_or_else(|| {
            self.error(node, format!("`{key}`: expected a string, got {}", value.kind()));
            Refused
        })
    }

    /// A workspace or output name: a string, or a whole number written bare (`workspace 2`).
    fn name(&mut self, node: &Node) -> Result<String, Refused> {
        let value = self.one(node)?;
        self.name_of(node, node.name(), value)
    }

    fn name_of(&mut self, node: &Node, key: &str, value: &Value) -> Result<String, Refused> {
        if let Some(number) = value.as_int() {
            return Ok(number.to_string());
        }
        self.text_of(node, key, value).map(str::to_owned)
    }

    fn word<'w>(&mut self, node: &Node, words: &[&'w str]) -> Result<&'w str, Refused> {
        let value = self.one(node)?;
        self.word_of(node, node.name(), value, words)
    }

    fn word_of<'w>(&mut self, node: &Node, key: &str, value: &Value, words: &[&'w str]) -> Result<&'w str, Refused> {
        let text = self.text_of(node, key, value)?;
        words.iter().copied().find(|word| *word == text).ok_or_else(|| {
            self.error(
                node,
                format!("`{key}`: expected one of {}, got {text:?}", words.join(", ")),
            );
            Refused
        })
    }

    fn number(&mut self, node: &Node, min: f64, max: f64) -> Result<f64, Refused> {
        let value = self.one(node)?;
        self.number_of(node, node.name(), value, min, max)
    }

    fn number_of(&mut self, node: &Node, key: &str, value: &Value, min: f64, max: f64) -> Result<f64, Refused> {
        match value.as_float() {
            Some(number) if number.is_finite() && (min..=max).contains(&number) => Ok(number),
            Some(number) if max == f64::MAX => {
                self.error(
                    node,
                    format!("`{key}`: expected a number of at least {min}, got {number}"),
                );
                Err(Refused)
            }
            Some(number) => {
                self.error(
                    node,
                    format!("`{key}`: expected a number from {min} to {max}, got {number}"),
                );
                Err(Refused)
            }
            None => {
                self.error(node, format!("`{key}`: expected a number, got {}", value.kind()));
                Err(Refused)
            }
        }
    }

    /// Two lengths, `size 640 360` or `position "10%" "5%"`.
    fn pair(&mut self, node: &Node) -> Result<(Length, Length), Refused> {
        match node.args() {
            [first, second] if node.props().is_empty() && !node.has_block() => {
                Ok((self.length(node, first)?, self.length(node, second)?))
            }
            _ => {
                self.error(
                    node,
                    format!(
                        "`{}`: expected two lengths, pixels or percentages: `640 360` or `\"50%\" \"40%\"`",
                        node.name()
                    ),
                );
                Err(Refused)
            }
        }
    }

    fn length(&mut self, node: &Node, value: &Value) -> Result<Length, Refused> {
        if let Some(pixels) = value.as_float() {
            if pixels.is_finite() && pixels >= 0.0 {
                return Ok(Length::Pixels(pixels));
            }
        } else if let Some(percent) = value
            .as_str()
            .and_then(|text| text.strip_suffix('%'))
            .and_then(|number| number.trim().parse::<f64>().ok())
            && percent.is_finite()
            && (0.0..=100.0).contains(&percent)
        {
            return Ok(Length::Percent(percent));
        }
        self.error(
            node,
            format!(
                "`{}`: expected pixels (a number of at least 0) or a percentage from \"0%\" to \"100%\"",
                node.name()
            ),
        );
        Err(Refused)
    }

    /// Checks that a key of properties (`border width=2 colour="#fff"`) has only `keys`, each once, and nothing else.
    fn fields(&mut self, node: &Node, keys: &[&str]) -> Result<(), Refused> {
        if node.props().is_empty() || !node.args().is_empty() || node.has_block() {
            self.error(
                node,
                format!("`{}`: expected properties: {}=…", node.name(), keys.join("=… ")),
            );
            return Err(Refused);
        }
        for (at, (key, _)) in node.props().iter().enumerate() {
            if !keys.contains(&key.as_str()) {
                self.error(node, format!("`{key}` is not one of {}", keys.join(", ")));
                return Err(Refused);
            }
            if node.props()[..at].iter().any(|(earlier, _)| earlier == key) {
                self.error(node, format!("`{key}` is written twice"));
                return Err(Refused);
            }
        }
        Ok(())
    }

    fn field_number(&mut self, node: &Node, key: &str, min: f64) -> Result<f64, Refused> {
        match node.prop(key) {
            Some(value) => self.number_of(node, key, value, min, f64::MAX),
            None => Ok(0.0),
        }
    }

    fn field_text(&mut self, node: &Node, key: &str) -> Result<String, Refused> {
        match node.prop(key) {
            Some(value) => self.text_of(node, key, value).map(str::to_owned),
            None => {
                self.error(node, format!("`{}`: `{key}` is missing", node.name()));
                Err(Refused)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;
    use crate::rules::{Facts, resolve};

    /// The rules and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin.
    fn read_text(text: &str) -> (Vec<Rule>, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("window-rules-{}-{}", std::process::id(), text.len()));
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
    fn every_key_of_a_rule_is_read() {
        let (rules, errors) = read_text(
            r##"window-rules {
    rule "pip" {
        match app-id="firefox" title-regex="^Picture" type="normal" xwayland=false
        float true
        size 480 "25%"
        position "70%" 20
        centre false
        workspace 2
        output "DP-1"
        focus false
        fullscreen false
        maximised false
        keep-above true
        sticky true
        decoration "none"
        idle-inhibit "fullscreen"
        opacity 0.9
        corner-radius 12
        background "#202020"
        border width=2 colour="#3584e4"
        shadow y=8 blur=24 colour="#00000055"
        reapply-on-reload true
    }
}
"##,
        );
        assert_eq!(errors, Vec::<String>::new());
        let [rule] = rules.as_slice() else {
            panic!("one rule: {rules:?}");
        };
        assert_eq!(rule.name, "pip");
        assert_eq!(rule.on_open.size, Some((Length::Pixels(480.0), Length::Percent(25.0))));
        assert_eq!(
            rule.on_open.position,
            Some((Length::Percent(70.0), Length::Pixels(20.0)))
        );
        assert_eq!(rule.on_open.workspace.as_deref(), Some("2"));
        assert_eq!(rule.while_matched.frameless, Some(true));
        assert_eq!(rule.while_matched.idle_inhibit, Some(IdleInhibit::Fullscreen));
        assert_eq!(rule.while_matched.shadow.as_ref().map(|shadow| shadow.blur), Some(24.0));
        assert!(rule.reapply_on_reload);
        let window = Facts {
            app_id: "firefox".to_owned(),
            title: "Picture-in-Picture".to_owned(),
            kind: "normal".to_owned(),
            ..Facts::default()
        };
        assert!(rule.test.matches(&window));
    }

    #[test]
    fn rules_keep_the_order_they_were_written_in() {
        let (rules, errors) = read_text(
            "window-rules {\n    rule \"b\" {\n        opacity 0.5\n    }\n    rule \"a\" {\n        opacity 0.8\n    }\n}\n",
        );
        assert_eq!(errors, Vec::<String>::new());
        let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, ["b", "a"]);
        let (_, look) = resolve(&rules, &Facts::default());
        assert_eq!(look.opacity, Some(0.8), "the later rule wins");
    }

    #[test]
    fn a_mistake_is_reported_with_its_line_and_leaves_its_rule_out() {
        let (rules, errors) = read_text(
            "window-rules {\n    rule \"good\" {\n        opacity 0.5\n    }\n    rule \"bad\" {\n        opacity 3\n        floaty true\n    }\n}\n",
        );
        let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, ["good"]);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("config.kdl:6:") && error.contains("from 0 to 1, got 3")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("config.kdl:7:") && error.contains("`floaty` is not a key of a rule")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| error.contains("the rule `bad` is left out")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_bad_regex_and_an_unknown_test_are_reported() {
        let (rules, errors) = read_text(
            "window-rules {\n    rule \"r\" {\n        match title-regex=\"(\"\n    }\n    rule \"s\" {\n        match colour=\"red\"\n    }\n}\n",
        );
        assert!(rules.is_empty());
        assert!(
            errors
                .iter()
                .any(|error| error.contains("config.kdl:3:") && error.contains("not a regular expression")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("config.kdl:6:")
                    && error.contains("`colour` is not something `match` tests")),
            "{errors:?}"
        );
    }
}
