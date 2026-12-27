//! Which windows a plugin's `config.kdl` setting is for. A [`Match`] is read from one node of the plugin's block, in either form:
//!
//! ```kdl
//! match app-id="firefox" title-regex="^Picture"
//! match {
//!     app-id "firefox"
//!     title-regex "^Picture"
//! }
//! ```
//!
//! and tested against the [`Facts`] of a window. The tests:
//!
//! | Key                                  | Value                          | Holds when                                          |
//! | ------------------------------------ | ------------------------------ | --------------------------------------------------- |
//! | `app-id`, `app-id-regex`             | a string, or a regex           | the app id is the string, or the regex finds it     |
//! | `title`, `title-regex`               | the same                       | the title                                           |
//! | `class`, `class-regex`               | the same                       | the class of an X11 window's `WM_CLASS`             |
//! | `instance`, `instance-regex`         | the same                       | the instance of an X11 window's `WM_CLASS`          |
//! | `parent-app-id`, `parent-app-id-regex` | the same                     | the app id of the window it is a dialog of          |
//! | `type`                               | `normal`, `dialog`, `modal`    | its kind (`dialog` takes in a modal dialog too)     |
//! | `xwayland`                           | `true`, `false`                | it is an X11 window                                 |
//! | `workspace`                          | a name or a whole number       | the id of its workspace                             |
//! | `output`                             | a name                         | the name of the output that shows it                |
//!
//! A window matches when every test given holds; a match with none matches every window. A key written twice, or in both its
//! plain and `-regex` form, is a mistake. Every mistake is a [`Problem`] with the file and line it is written on.

use gnoblin::Client;
use gnoblin::config::{Node, Problem, Value};
use gnoblin::stdlib::prelude::*;
use regex::Regex;

/// What a match can test of a window, read from the window when it is matched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub app_id: String,
    pub title: String,
    /// The class and instance of an X11 window's `WM_CLASS`; empty for a Wayland window.
    pub class: String,
    pub instance: String,
    /// `normal`, `dialog` or `modal`.
    pub kind: String,
    pub xwayland: bool,
    /// The app id of the window this one is a dialog of.
    pub parent_app_id: Option<String>,
    /// The id of the window's workspace, and the name of the output that shows it.
    pub workspace: Option<String>,
    pub output: Option<String>,
}

impl Facts {
    /// What `client` is now. A value the window cannot give (it closed) reads as empty.
    #[must_use]
    pub fn of(client: &Client) -> Facts {
        Facts {
            app_id: client.app_id().unwrap_or_default(),
            title: client.title().unwrap_or_default(),
            class: client.x11_class().unwrap_or_default(),
            instance: client.x11_instance().unwrap_or_default(),
            kind: client.kind().unwrap_or_default(),
            xwayland: client.xwayland().unwrap_or(false),
            parent_app_id: client
                .parent_window()
                .ok()
                .flatten()
                .and_then(|parent| parent.app_id().ok()),
            workspace: client
                .workspace()
                .ok()
                .flatten()
                .and_then(|workspace| workspace.id().ok()),
            output: client.output().ok().flatten().and_then(|output| output.name().ok()),
        }
    }
}

/// A test of one text: equal to a string, or found by a regular expression.
#[derive(Clone, Debug)]
pub enum Text {
    Exact(String),
    Regex(Regex),
}

impl Text {
    /// Whether `text` passes the test.
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(want) => want == text,
            Self::Regex(regex) => regex.is_match(text),
        }
    }
}

/// The tests of a match: a window matches when every test that is given holds. A match with none matches every window.
#[derive(Clone, Debug, Default)]
pub struct Match {
    pub app_id: Option<Text>,
    pub title: Option<Text>,
    pub class: Option<Text>,
    pub instance: Option<Text>,
    pub kind: Option<String>,
    pub xwayland: Option<bool>,
    pub parent_app_id: Option<Text>,
    pub workspace: Option<String>,
    pub output: Option<String>,
}

impl Match {
    /// Reads the tests of `node`: its properties (`match app-id="foot"`), its children (`match { app-id "foot" }`), or both.
    ///
    /// # Errors
    ///
    /// The node has arguments or no test, a test is not one of the keys above, is written twice, has a value of the wrong kind,
    /// or a `-regex` test is not a regular expression. The problem names the line of the test, or of the node.
    pub fn parse(node: &Node) -> Result<Match, Problem> {
        if !node.args().is_empty() || (node.props().is_empty() && node.children().is_empty()) {
            return Err(node.problem(format!(
                "`{}` takes tests: `{0} app-id=\"foot\" title-regex=\"^~\"` or `{0} {{ app-id \"foot\" }}`",
                node.name()
            )));
        }
        let mut test = Match::default();
        for (key, value) in node.props() {
            test.read(node, key, value)?;
        }
        for child in node.children() {
            match child.args() {
                [value] if child.props().is_empty() && !child.has_block() => test.read(child, child.name(), value)?,
                _ => return Err(child.problem(format!("`{}` takes one value", child.name()))),
            }
        }
        Ok(test)
    }

    /// Reads the test `key` = `value`, written at `node`.
    fn read(&mut self, node: &Node, key: &str, value: &Value) -> Result<(), Problem> {
        let (field, regex) = match key.strip_suffix("-regex") {
            Some(field) => (field, true),
            None => (key, false),
        };
        let twice = || {
            node.problem(format!(
                "`{field}` is tested twice: write `{field}` or `{field}-regex`, once"
            ))
        };
        let slot = match field {
            "app-id" => &mut self.app_id,
            "title" => &mut self.title,
            "class" => &mut self.class,
            "instance" => &mut self.instance,
            "parent-app-id" => &mut self.parent_app_id,
            "type" if !regex => {
                if self.kind.is_some() {
                    return Err(twice());
                }
                self.kind = Some(word(node, key, value, &["normal", "dialog", "modal"])?.to_owned());
                return Ok(());
            }
            "xwayland" if !regex => {
                if self.xwayland.is_some() {
                    return Err(twice());
                }
                self.xwayland =
                    Some(value.as_bool().ok_or_else(|| {
                        node.problem(format!("`{key}`: expected true or false, got {}", value.kind()))
                    })?);
                return Ok(());
            }
            "workspace" | "output" if !regex => {
                let slot = if field == "workspace" {
                    &mut self.workspace
                } else {
                    &mut self.output
                };
                if slot.is_some() {
                    return Err(twice());
                }
                *slot = Some(match value.as_int() {
                    Some(number) => number.to_string(),
                    None => text(node, key, value)?.to_owned(),
                });
                return Ok(());
            }
            _ => return Err(node.problem(format!("`{key}` is not something a match tests"))),
        };
        if slot.is_some() {
            return Err(twice());
        }
        let text = text(node, key, value)?;
        *slot = Some(if regex {
            Text::Regex(
                Regex::new(text)
                    .map_err(|error| node.problem(format!("`{key}` is not a regular expression: {error}")))?,
            )
        } else {
            Text::Exact(text.to_owned())
        });
        Ok(())
    }

    /// Whether the window `facts` describes passes every test.
    #[must_use]
    pub fn matches(&self, facts: &Facts) -> bool {
        let text = |test: &Option<Text>, value: &str| test.as_ref().is_none_or(|test| test.matches(value));
        text(&self.app_id, &facts.app_id)
            && text(&self.title, &facts.title)
            && text(&self.class, &facts.class)
            && text(&self.instance, &facts.instance)
            // `dialog` takes in a modal dialog too: a modal dialog is a dialog that also blocks its parent.
            && self.kind.as_ref().is_none_or(|kind| {
                kind == &facts.kind || (kind == "dialog" && facts.kind == "modal")
            })
            && self.xwayland.is_none_or(|xwayland| xwayland == facts.xwayland)
            && self.parent_app_id.as_ref().is_none_or(|test| {
                facts.parent_app_id.as_deref().is_some_and(|parent| test.matches(parent))
            })
            && self.workspace.as_ref().is_none_or(|want| facts.workspace.as_ref() == Some(want))
            && self.output.as_ref().is_none_or(|want| facts.output.as_ref() == Some(want))
    }
}

fn text<'v>(node: &Node, key: &str, value: &'v Value) -> Result<&'v str, Problem> {
    value
        .as_str()
        .ok_or_else(|| node.problem(format!("`{key}`: expected a string, got {}", value.kind())))
}

fn word<'w>(node: &Node, key: &str, value: &Value, words: &[&'w str]) -> Result<&'w str, Problem> {
    let found = text(node, key, value)?;
    words
        .iter()
        .copied()
        .find(|word| *word == found)
        .ok_or_else(|| node.problem(format!("`{key}`: expected one of {}, got {found:?}", words.join(", "))))
}

#[cfg(test)]
mod tests {
    use gnoblin::config::Block;
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The `match` node of the block `test { … }` of a `config.kdl` holding `text`.
    fn block(text: &str) -> Block {
        let dir = std::env::temp_dir().join(format!("window-match-{}-{}", std::process::id(), text.len()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads");
        Block::from_records(&sections[0].block).expect("the records")
    }

    fn parse(text: &str) -> Result<Match, String> {
        let block = block(text);
        Match::parse(block.get("match").expect("written once").expect("a match")).map_err(|problem| problem.to_string())
    }

    fn firefox_pip() -> Facts {
        Facts {
            app_id: "firefox".to_owned(),
            title: "Picture-in-Picture".to_owned(),
            kind: "normal".to_owned(),
            workspace: Some("2".to_owned()),
            ..Facts::default()
        }
    }

    #[test]
    fn the_property_form_and_the_child_form_read_the_same() {
        let props = parse(
            "test {\n    match app-id=\"firefox\" title-regex=\"^Picture\" type=\"normal\" xwayland=false workspace=2\n}\n",
        )
        .expect("the property form");
        let children = parse(
            "test {\n    match {\n        app-id \"firefox\"\n        title-regex \"^Picture\"\n        type \"normal\"\n        xwayland false\n        workspace 2\n    }\n}\n",
        )
        .expect("the child form");
        for test in [&props, &children] {
            assert!(test.matches(&firefox_pip()));
            assert!(!test.matches(&Facts {
                title: "Library".to_owned(),
                ..firefox_pip()
            }));
            assert!(!test.matches(&Facts {
                xwayland: true,
                ..firefox_pip()
            }));
        }
    }

    #[test]
    fn a_dialog_test_takes_in_a_modal_one_and_a_parent_test_needs_a_parent() {
        let test =
            parse("test {\n    match type=\"dialog\" parent-app-id-regex=\"^org\\\\.gnome\"\n}\n").expect("reads");
        let dialog = Facts {
            kind: "modal".to_owned(),
            parent_app_id: Some("org.gnome.Nautilus".to_owned()),
            ..Facts::default()
        };
        assert!(test.matches(&dialog));
        assert!(!test.matches(&Facts {
            parent_app_id: None,
            ..dialog
        }));
    }

    #[test]
    fn mistakes_name_their_line() {
        let twice =
            parse("test {\n    match {\n        title \"a\"\n        title-regex \"b\"\n    }\n}\n").unwrap_err();
        assert!(
            twice.contains("config.kdl:4:") && twice.contains("tested twice"),
            "{twice}"
        );
        let regex = parse("test {\n    match title-regex=\"(\"\n}\n").unwrap_err();
        assert!(
            regex.contains("config.kdl:2:") && regex.contains("not a regular expression"),
            "{regex}"
        );
        let unknown = parse("test {\n    match colour=\"red\"\n}\n").unwrap_err();
        assert!(unknown.contains("`colour` is not something a match tests"), "{unknown}");
        let empty = parse("test {\n    match\n}\n").unwrap_err();
        assert!(empty.contains("takes tests"), "{empty}");
    }
}
