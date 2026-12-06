//! The plugin's block of `config.kdl`: read with the session's own reader (the same file, the same includes), turned into
//! [`Rule`]s, every mistake named with the file and line it was written on.

use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;
use std::time::SystemTime;

use gnoblin_config::kdl::{Document, read};
use gnoblin_config::{Environment, Path, Value, locate};
use gnoblin_kdl::{Options, RESERVED_KEYS, Severity};
use regex::Regex;

use crate::rules::{Border, IdleInhibit, Length, Match, OnOpen, Rule, Shadow, Text, WhileMatched};

/// The name of the block, the plugin's name.
pub(crate) const SECTION: &str = "window-rules";

/// What the files the block was read from looked like: a change to any of them is a change of the block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stamp(Vec<(PathBuf, Option<(SystemTime, u64, u64)>)>);

impl Stamp {
    fn of(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        Self(
            paths
                .into_iter()
                .map(|path| {
                    let seen = std::fs::metadata(&path)
                        .ok()
                        .and_then(|meta| Some((meta.modified().ok()?, meta.len(), meta.ino())));
                    (path, seen)
                })
                .collect(),
        )
    }

    /// The same files, looked at again.
    pub(crate) fn again(&self) -> Self {
        Self::of(self.0.iter().map(|(path, _)| path.clone()))
    }
}

/// One read of the block.
pub(crate) struct Reading {
    /// The rules, or `None` when the file could not be read at all: the rules in force stay, as the session keeps its last good
    /// document.
    pub(crate) rules: Option<Vec<Rule>>,
    /// Every mistake in the block, each as `file:line:column: what`.
    pub(crate) errors: Vec<String>,
    pub(crate) stamp: Stamp,
}

/// Reads the block from the `config.kdl` the session reads.
pub(crate) fn load() -> Reading {
    let environment = Environment::from_env();
    let Ok(located) = locate(&environment) else {
        return Reading {
            rules: Some(Vec::new()),
            errors: Vec::new(),
            stamp: Stamp::default(),
        };
    };
    let path = located.path().to_path_buf();
    if !path.exists() {
        return Reading {
            rules: Some(Vec::new()),
            errors: Vec::new(),
            stamp: Stamp::of([path]),
        };
    }
    let options = Options {
        home: environment.home.clone(),
        ..Options::default()
    };
    let document = read(&path, &options);
    let mut files: Vec<PathBuf> = document
        .loaded
        .sources
        .files()
        .map(|(_, file)| file.to_path_buf())
        .collect();
    if !files.contains(&path) {
        files.insert(0, path);
    }
    let stamp = Stamp::of(files);
    // A file that could not be read or lowered has an empty document; the session reports why.
    if document.value.as_table().is_none_or(|table| table.is_empty())
        && document
            .diagnostics
            .iter()
            .any(|found| found.severity == Severity::Error)
    {
        return Reading {
            rules: None,
            errors: Vec::new(),
            stamp,
        };
    }
    let (rules, errors) = rules_of(&document);
    Reading {
        rules: Some(rules),
        errors,
        stamp,
    }
}

/// The rules of the document's block, and the mistakes, each with its place.
pub(crate) fn rules_of(document: &Document) -> (Vec<Rule>, Vec<String>) {
    let root = Path::root().key("plugin-sections").key(SECTION);
    let section = document
        .value
        .as_table()
        .and_then(|table| table.get("plugin-sections"))
        .and_then(Value::as_table)
        .and_then(|sections| sections.get(SECTION));
    let mut reader = Reader {
        document,
        errors: Vec::new(),
    };
    let Some(section) = section else {
        return (Vec::new(), Vec::new());
    };
    let Some(table) = section.as_table() else {
        return (Vec::new(), Vec::new());
    };
    let mut rules = Vec::new();
    for (key, value) in table {
        if RESERVED_KEYS.contains(&key.as_str()) {
            continue;
        }
        let at = root.key(key);
        if key != "rule" {
            reader.error(
                &at,
                format!("`{key}` is not a key of `{SECTION}`; write each rule as `rule \"name\" {{ … }}`"),
            );
            continue;
        }
        match value {
            Value::List(items) => {
                for (index, item) in items.iter().enumerate() {
                    if let Some(rule) = reader.rule(item, &at.entry(index)) {
                        rules.push(rule);
                    }
                }
            }
            item => {
                if let Some(rule) = reader.rule(item, &at) {
                    rules.push(rule);
                }
            }
        }
    }
    (rules, reader.errors)
}

/// Reads values and keeps the mistakes, each with the place it was written.
struct Reader<'a> {
    document: &'a Document,
    errors: Vec<String>,
}

/// The value of a key could not be used; the reason is already kept.
struct Refused;

impl Reader<'_> {
    fn error(&mut self, at: &Path, what: String) {
        let place = self
            .document
            .spans
            .nearest(at)
            .map(|span| self.document.loaded.sources.locate(span));
        self.errors.push(match place {
            Some(place) => format!("{place}: {what}"),
            None => what,
        });
    }

    /// One rule, or `None` when it holds a mistake: a rule is used whole or not at all.
    fn rule(&mut self, value: &Value, at: &Path) -> Option<Rule> {
        let Some(table) = value.as_table() else {
            self.error(at, "a rule is a block: `rule \"name\" { … }`".to_owned());
            return None;
        };
        let name = table.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut rule = Rule {
            name: name.clone(),
            ..Rule::default()
        };
        let before = self.errors.len();
        for (key, value) in table {
            let at = at.key(key);
            let _ = self.rule_key(&mut rule, key, value, &at);
        }
        if self.errors.len() > before {
            let leaving = format!("the rule `{name}` is left out until it is fixed");
            self.error(at, leaving);
            return None;
        }
        Some(rule)
    }

    fn rule_key(&mut self, rule: &mut Rule, key: &str, value: &Value, at: &Path) -> Result<(), Refused> {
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
        match key {
            "key" => {}
            "match" => rule.test = self.test(value, at)?,
            "float" => *floating = Some(self.flag(value, at)?),
            "size" => *size = Some(self.pair(value, at)?),
            "position" => *position = Some(self.pair(value, at)?),
            "centre" => *centre = Some(self.flag(value, at)?),
            "workspace" => *workspace = Some(self.name(value, at)?),
            "output" => *output = Some(self.name(value, at)?),
            "focus" => *focus = Some(self.flag(value, at)?),
            "fullscreen" => *fullscreen = Some(self.flag(value, at)?),
            "maximised" => *maximised = Some(self.flag(value, at)?),
            "keep-above" => *keep_above = Some(self.flag(value, at)?),
            "sticky" => *sticky = Some(self.flag(value, at)?),
            "decoration" => {
                *frameless = Some(match self.word(value, at, &["none", "default"])? {
                    "none" => true,
                    _ => false,
                });
            }
            "idle-inhibit" => {
                *idle_inhibit = Some(match self.word(value, at, &["open", "focused", "fullscreen"])? {
                    "open" => IdleInhibit::Open,
                    "focused" => IdleInhibit::Focused,
                    _ => IdleInhibit::Fullscreen,
                });
            }
            "opacity" => *opacity = Some(self.number(value, at, 0.0, 1.0)?),
            "corner-radius" => *corner_radius = Some(self.number(value, at, 0.0, f64::MAX)?),
            "background" => *background = Some(self.text(value, at)?.to_owned()),
            "border" => {
                let fields = self.fields(value, at, &["width", "colour"])?;
                *border = Some(Border {
                    width: self.field_number(fields, at, "width", 0.0)?,
                    colour: self.field_text(fields, at, "colour")?,
                });
            }
            "shadow" => {
                let fields = self.fields(value, at, &["x", "y", "blur", "spread", "colour"])?;
                *shadow = Some(Shadow {
                    x: self.field_number(fields, at, "x", f64::MIN)?,
                    y: self.field_number(fields, at, "y", f64::MIN)?,
                    blur: self.field_number(fields, at, "blur", 0.0)?,
                    spread: self.field_number(fields, at, "spread", f64::MIN)?,
                    colour: self.field_text(fields, at, "colour")?,
                });
            }
            "reapply-on-reload" => rule.reapply_on_reload = self.flag(value, at)?,
            other => {
                self.error(at, format!("`{other}` is not a key of a rule"));
                return Err(Refused);
            }
        }
        Ok(())
    }

    /// The tests of `match`.
    fn test(&mut self, value: &Value, at: &Path) -> Result<Match, Refused> {
        let Some(table) = value.as_table() else {
            self.error(
                at,
                "`match` takes properties: `match app-id=\"foot\" title-regex=\"^~\"`".to_owned(),
            );
            return Err(Refused);
        };
        let mut test = Match::default();
        for (key, value) in table {
            let at = at.key(key);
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
                    test.kind = Some(self.word(value, &at, &["normal", "dialog", "modal"])?.to_owned());
                    continue;
                }
                "xwayland" if !regex => {
                    test.xwayland = Some(self.flag(value, &at)?);
                    continue;
                }
                "workspace" if !regex => {
                    test.workspace = Some(self.name(value, &at)?);
                    continue;
                }
                "output" if !regex => {
                    test.output = Some(self.name(value, &at)?);
                    continue;
                }
                _ => {
                    self.error(&at, format!("`{key}` is not something `match` tests"));
                    return Err(Refused);
                }
            };
            if slot.is_some() {
                self.error(
                    &at,
                    format!("`{field}` is tested twice: write `{field}` or `{field}-regex`"),
                );
                return Err(Refused);
            }
            let text = self.text(value, &at)?;
            *slot = Some(if regex {
                match Regex::new(text) {
                    Ok(compiled) => Text::Regex(compiled),
                    Err(error) => {
                        self.error(&at, format!("`{key}` is not a regular expression: {error}"));
                        return Err(Refused);
                    }
                }
            } else {
                Text::Exact(text.to_owned())
            });
        }
        Ok(test)
    }

    fn flag(&mut self, value: &Value, at: &Path) -> Result<bool, Refused> {
        value.as_bool().ok_or_else(|| {
            self.error(at, format!("expected true or false, got {}", value.kind()));
            Refused
        })
    }

    fn text<'v>(&mut self, value: &'v Value, at: &Path) -> Result<&'v str, Refused> {
        value.as_str().ok_or_else(|| {
            self.error(at, format!("expected a string, got {}", value.kind()));
            Refused
        })
    }

    /// A workspace or output name: a string, or a whole number written bare (`workspace 2`).
    fn name(&mut self, value: &Value, at: &Path) -> Result<String, Refused> {
        if let Some(number) = value.as_integer() {
            return Ok(number.to_string());
        }
        self.text(value, at).map(str::to_owned)
    }

    fn word<'w>(&mut self, value: &Value, at: &Path, words: &[&'w str]) -> Result<&'w str, Refused> {
        let text = self.text(value, at)?;
        words.iter().copied().find(|word| *word == text).ok_or_else(|| {
            self.error(at, format!("expected one of {}, got {text:?}", words.join(", ")));
            Refused
        })
    }

    fn number(&mut self, value: &Value, at: &Path, min: f64, max: f64) -> Result<f64, Refused> {
        match value.as_number() {
            Some(number) if number.is_finite() && (min..=max).contains(&number) => Ok(number),
            Some(number) if max == f64::MAX => {
                self.error(at, format!("expected a number of at least {min}, got {number}"));
                Err(Refused)
            }
            Some(number) => {
                self.error(at, format!("expected a number from {min} to {max}, got {number}"));
                Err(Refused)
            }
            None => {
                self.error(at, format!("expected a number, got {}", value.kind()));
                Err(Refused)
            }
        }
    }

    /// Two lengths, `size 640 360` or `position "10%" "5%"`.
    fn pair(&mut self, value: &Value, at: &Path) -> Result<(Length, Length), Refused> {
        match value.as_list() {
            Some([first, second]) => Ok((self.length(first, &at.entry(0))?, self.length(second, &at.entry(1))?)),
            _ => {
                self.error(
                    at,
                    "expected two lengths, pixels or percentages: `640 360` or `\"50%\" \"40%\"`".to_owned(),
                );
                Err(Refused)
            }
        }
    }

    fn length(&mut self, value: &Value, at: &Path) -> Result<Length, Refused> {
        if let Some(pixels) = value.as_number() {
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
            at,
            "expected pixels (a number of at least 0) or a percentage from \"0%\" to \"100%\"".to_owned(),
        );
        Err(Refused)
    }

    fn fields<'v>(
        &mut self,
        value: &'v Value,
        at: &Path,
        keys: &[&str],
    ) -> Result<&'v std::collections::BTreeMap<String, Value>, Refused> {
        let Some(table) = value.as_table() else {
            self.error(at, format!("expected properties: {}", keys.join("=… ")));
            return Err(Refused);
        };
        if let Some(unknown) = table.keys().find(|key| !keys.contains(&key.as_str())) {
            self.error(
                &at.key(unknown),
                format!("`{unknown}` is not one of {}", keys.join(", ")),
            );
            return Err(Refused);
        }
        Ok(table)
    }

    fn field_number(
        &mut self,
        fields: &std::collections::BTreeMap<String, Value>,
        at: &Path,
        key: &str,
        min: f64,
    ) -> Result<f64, Refused> {
        match fields.get(key) {
            Some(value) => self.number(value, &at.key(key), min, f64::MAX),
            None => Ok(0.0),
        }
    }

    fn field_text(
        &mut self,
        fields: &std::collections::BTreeMap<String, Value>,
        at: &Path,
        key: &str,
    ) -> Result<String, Refused> {
        match fields.get(key) {
            Some(value) => self.text(value, &at.key(key)).map(str::to_owned),
            None => {
                self.error(at, format!("`{key}` is missing"));
                Err(Refused)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Facts, resolve};

    /// The rules and mistakes of a `config.kdl` holding `text`.
    fn read_text(text: &str) -> (Vec<Rule>, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("window-rules-{}-{}", std::process::id(), text.len()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let document = read(&path, &Options::default());
        let read = rules_of(&document);
        let _ = std::fs::remove_dir_all(&dir);
        read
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
