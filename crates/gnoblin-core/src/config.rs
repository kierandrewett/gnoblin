//! A plugin's own settings: its block of `config.kdl`, as the user wrote it.
//!
//! ```kdl
//! clock {
//!     format "%H:%M"
//!     zone "Europe/London" offset=1
//! }
//! ```
//!
//! The plugin `clock` reads the two keys with [`Gnoblin::config`](crate::Gnoblin::config): a [`Block`] of [`Node`]s, each with
//! its arguments, properties and children as typed [`Value`]s and the [`Place`] it is written at. The host's keys of a section
//! (`enabled`, `path`, `command`, `isolate`) are not in it. A setting that is wrong is a [`Problem`] with the file and line; the
//! plugin logs it with [`Gnoblin::report_config`](crate::Gnoblin::report_config) and goes on with the settings that are right.
//! `gnoblinctl config validate` checks the host's keys of a section and none of the plugin's: a plugin checks its own when it
//! reads them.
//!
//! When an edit of `config.kdl` changes the plugin's keys, its [`Gnoblin::on_config`](crate::Gnoblin::on_config) callbacks run
//! with the new block. A plugin that has none is reloaded instead, and its entry function reads the new block.
//!
//! ```no_run
//! # fn plugin(g: &gnoblin_core::Gnoblin) -> gnoblin_core::host::Result<()> {
//! fn apply(g: &gnoblin_core::Gnoblin, block: &gnoblin_core::config::Block) {
//!     for problem in block.unknown(&["format"]) {
//!         g.report_config(&problem);
//!     }
//!     match block.get("format").map(|node| node.string()) {
//!         Some(Ok(format)) => g.log(&format!("clock: {format}")),
//!         Some(Err(problem)) => g.report_config(&problem),
//!         None => g.log("clock: the default format"),
//!     }
//! }
//! apply(g, &g.config()?);
//! g.on_config(apply)?;
//! # Ok(())
//! # }
//! ```

use std::fmt;

/// A value of `config.kdl`: an argument or a property.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A string.
    Str(String),
    /// A whole number.
    Int(i64),
    /// A number with a fraction or an exponent (or a whole number too large for an `i64`).
    Float(f64),
    /// `true` or `false` (`#true`, `#false`).
    Bool(bool),
    /// `#null`.
    Null,
}

impl Value {
    /// The string, if this is one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(text) => Some(text),
            _ => None,
        }
    }

    /// The boolean, if this is one.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    /// The whole number, if this is one.
    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(number) => Some(*number),
            _ => None,
        }
    }

    /// The number, if this is one: a whole number is a number too.
    #[must_use]
    pub fn as_float(&self) -> Option<f64> {
        match self {
            #[allow(clippy::cast_precision_loss)] // a setting is not a number past 2^53
            Value::Int(number) => Some(*number as f64),
            Value::Float(number) => Some(*number),
            _ => None,
        }
    }

    /// The word a message uses for the kind of value.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Str(_) => "a string",
            Value::Int(_) => "a whole number",
            Value::Float(_) => "a number",
            Value::Bool(_) => "a boolean",
            Value::Null => "#null",
        }
    }
}

/// Where a node is written: the file as messages show it (relative to the directory of the main `config.kdl`) and the line,
/// counted from 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// The file.
    pub file: String,
    /// The line.
    pub line: u32,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// A setting that is wrong: where, and what is wrong with it. Its text is `FILE:LINE: message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The file the setting is written in.
    pub file: String,
    /// The line it is written on.
    pub line: u32,
    /// What is wrong with it.
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.message)
    }
}

impl std::error::Error for Problem {}

/// One key of the block, as written: `name (arg)... (prop=value)... { children }`.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    name: String,
    ty: Option<String>,
    args: Vec<Value>,
    props: Vec<(String, Value)>,
    children: Vec<Node>,
    has_block: bool,
    place: Place,
}

impl Node {
    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its type annotation (`(u8)size 5` has `u8`), if written.
    #[must_use]
    pub fn ty(&self) -> Option<&str> {
        self.ty.as_deref()
    }

    /// Its arguments, in order.
    #[must_use]
    pub fn args(&self) -> &[Value] {
        &self.args
    }

    /// The argument at `index`.
    #[must_use]
    pub fn arg(&self, index: usize) -> Option<&Value> {
        self.args.get(index)
    }

    /// Its properties, in the order written.
    #[must_use]
    pub fn props(&self) -> &[(String, Value)] {
        &self.props
    }

    /// The property `name`; the last one written wins.
    #[must_use]
    pub fn prop(&self, name: &str) -> Option<&Value> {
        self.props
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    /// Its children, in order: empty when it has no block (or an empty one).
    #[must_use]
    pub fn children(&self) -> &[Node] {
        &self.children
    }

    /// The child `name`; the last one written wins.
    #[must_use]
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().rev().find(|child| child.name == name)
    }

    /// Every child called `name`, in order.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }

    /// Whether it is written with a block (`name { }`), even an empty one.
    #[must_use]
    pub fn has_block(&self) -> bool {
        self.has_block
    }

    /// Where it is written.
    #[must_use]
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// A [`Problem`] at this node's place.
    #[must_use]
    pub fn problem(&self, message: impl Into<String>) -> Problem {
        Problem {
            file: self.place.file.clone(),
            line: self.place.line,
            message: message.into(),
        }
    }

    /// A problem for each child whose name is not in `known`.
    #[must_use]
    pub fn unknown(&self, known: &[&str]) -> Vec<Problem> {
        unknown(&self.children, known, &format!("`{}`", self.name))
    }

    /// The one argument of a key written `name VALUE`, with nothing else: no other argument, property or block.
    fn single(&self, wanted: &str) -> Result<&Value, Problem> {
        match (self.args.as_slice(), self.props.is_empty(), self.has_block) {
            ([value], true, false) => Ok(value),
            _ => Err(self.problem(format!("`{}` takes one value, {wanted}, and nothing else", self.name))),
        }
    }

    fn wrong(&self, wanted: &str, value: &Value) -> Problem {
        self.problem(format!("`{}` takes {wanted}, not {}", self.name, value.kind()))
    }

    /// The boolean of `name true` or `name false`.
    ///
    /// # Errors
    ///
    /// The key has another value, more than one, or a property or a block.
    pub fn bool(&self) -> Result<bool, Problem> {
        let value = self.single("true or false")?;
        value.as_bool().ok_or_else(|| self.wrong("true or false", value))
    }

    /// The whole number of `name 3`.
    ///
    /// # Errors
    ///
    /// As [`Node::bool`].
    pub fn int(&self) -> Result<i64, Problem> {
        let value = self.single("a whole number")?;
        value.as_int().ok_or_else(|| self.wrong("a whole number", value))
    }

    /// The number of `name 0.5` (a whole number is a number too).
    ///
    /// # Errors
    ///
    /// As [`Node::bool`].
    pub fn float(&self) -> Result<f64, Problem> {
        let value = self.single("a number")?;
        value.as_float().ok_or_else(|| self.wrong("a number", value))
    }

    /// The string of `name "text"`.
    ///
    /// # Errors
    ///
    /// As [`Node::bool`].
    pub fn string(&self) -> Result<&str, Problem> {
        let value = self.single("a string")?;
        value.as_str().ok_or_else(|| self.wrong("a string", value))
    }

    /// The strings of `name "a" "b" "c"`: one or more, as a command and its arguments are written.
    ///
    /// # Errors
    ///
    /// The key has no argument, an argument that is not a string, or a property or a block.
    pub fn strings(&self) -> Result<Vec<String>, Problem> {
        if self.args.is_empty() || !self.props.is_empty() || self.has_block {
            return Err(self.problem(format!("`{}` takes one or more strings and nothing else", self.name)));
        }
        self.args
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| self.wrong("strings", value))
            })
            .collect()
    }
}

/// A plugin's own block of `config.kdl`: the keys of its section that are not the host's, in the order written. Empty when the
/// section has none (`name true`, or no section at all).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    nodes: Vec<Node>,
}

impl Block {
    /// Every key, in order.
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The key `name`; the last one written wins.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().rev().find(|node| node.name == name)
    }

    /// Every key called `name`, in order.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.nodes.iter().filter(move |node| node.name == name)
    }

    /// Whether the block has no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// A problem for each key whose name is not in `known`.
    #[must_use]
    pub fn unknown(&self, known: &[&str]) -> Vec<Problem> {
        unknown(&self.nodes, known, "this plugin's section")
    }

    /// A block from the records `gnoblin_kdl::plugins` writes (`PluginSection::block`), as the core would give it: for a plugin's
    /// tests, which read a `config.kdl` without a session.
    ///
    /// # Errors
    ///
    /// The text is not in those records.
    #[doc(hidden)]
    pub fn from_records(text: &str) -> Result<Block, String> {
        Block::decode(text)
    }

    /// Reads the records the core's `config_block` gives (`gnoblin_kdl::plugins`, "A plugin's block").
    ///
    /// # Errors
    ///
    /// The text is not in those records: the core and this SDK disagree, which is a bug.
    pub(crate) fn decode(text: &str) -> Result<Block, String> {
        // The node being read at each depth: a node is complete, and joins its parent, when one at its depth or above begins.
        let mut open: Vec<Node> = Vec::new();
        let mut roots: Vec<Node> = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let fail = |what: &str| format!("record {}: {what}: {line:?}", number + 1);
            let mut fields = line.split('\t');
            match fields.next() {
                Some("N") => {
                    let depth: usize = fields
                        .next()
                        .and_then(|depth| depth.parse().ok())
                        .ok_or_else(|| fail("no depth"))?;
                    let name = unescape(fields.next().ok_or_else(|| fail("no name"))?);
                    let ty = unescape(fields.next().ok_or_else(|| fail("no type"))?);
                    let has_block = fields.next() == Some("1");
                    if depth > open.len() {
                        return Err(fail("a node deeper than its parent"));
                    }
                    close(&mut open, &mut roots, depth);
                    open.push(Node {
                        name,
                        ty: (!ty.is_empty()).then_some(ty),
                        args: Vec::new(),
                        props: Vec::new(),
                        children: Vec::new(),
                        has_block,
                        place: Place::default(),
                    });
                }
                Some("@") => {
                    let node = open.last_mut().ok_or_else(|| fail("a place of no node"))?;
                    node.place.line = fields
                        .next()
                        .and_then(|line| line.parse().ok())
                        .ok_or_else(|| fail("no line"))?;
                    node.place.file = unescape(fields.next().ok_or_else(|| fail("no file"))?);
                }
                Some("A") => {
                    let _ty = fields.next();
                    let value =
                        value(fields.next().ok_or_else(|| fail("no value"))?).ok_or_else(|| fail("a bad value"))?;
                    open.last_mut()
                        .ok_or_else(|| fail("an argument of no node"))?
                        .args
                        .push(value);
                }
                Some("P") => {
                    let name = unescape(fields.next().ok_or_else(|| fail("no name"))?);
                    let _ty = fields.next();
                    let value =
                        value(fields.next().ok_or_else(|| fail("no value"))?).ok_or_else(|| fail("a bad value"))?;
                    open.last_mut()
                        .ok_or_else(|| fail("a property of no node"))?
                        .props
                        .push((name, value));
                }
                Some("") if line.is_empty() => {}
                _ => return Err(fail("an unknown record")),
            }
        }
        close(&mut open, &mut roots, 0);
        Ok(Block { nodes: roots })
    }
}

/// Completes every open node at `depth` and below, each into its parent (or the roots).
fn close(open: &mut Vec<Node>, roots: &mut Vec<Node>, depth: usize) {
    while open.len() > depth {
        let node = open.pop().expect("an open node");
        match open.last_mut() {
            Some(parent) => parent.children.push(node),
            None => roots.push(node),
        }
    }
}

fn value(text: &str) -> Option<Value> {
    let (kind, rest) = text.split_at_checked(1)?;
    Some(match kind {
        "s" => Value::Str(unescape(rest)),
        "i" => match rest.parse() {
            Ok(number) => Value::Int(number),
            Err(_) => Value::Float(rest.parse().ok()?),
        },
        "f" => Value::Float(rest.parse().ok()?),
        "b" => Value::Bool(rest == "true"),
        "n" => Value::Null,
        _ => return None,
    })
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn unknown(nodes: &[Node], known: &[&str], within: &str) -> Vec<Problem> {
    nodes
        .iter()
        .filter(|node| !known.contains(&node.name.as_str()))
        .map(|node| {
            let names = known
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ");
            node.problem(format!("`{}` is no key of {within}; the keys are {names}", node.name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Block, Place, Value};

    #[test]
    fn the_records_of_the_core_read_back_as_the_block_was_written() {
        let text = "N\t0\tformat\t\t0\n@\t5\tconfig.kdl\nA\t\ts%H:%M\\tsharp\n\
                    N\t0\tsize\tu8\t0\n@\t6\tconfig.kdl\nA\t\ti5\nP\tbig\t\tbtrue\nP\tscale\t\tf0.5\n\
                    N\t0\tzone\t\t1\n@\t7\tconfig.kdl\nA\t\tn\n\
                    N\t1\tname\t\t0\n@\t8\tconfig.kdl\nA\t\tsEurope/London\n\
                    N\t0\tlast\t\t1\n@\t10\tinc/more.kdl\n";
        let block = Block::decode(text).expect("decodes");
        let names: Vec<&str> = block.nodes().iter().map(super::Node::name).collect();
        assert_eq!(names, ["format", "size", "zone", "last"]);
        assert_eq!(block.get("format").unwrap().string(), Ok("%H:%M\tsharp"));
        let size = block.get("size").unwrap();
        assert_eq!(size.ty(), Some("u8"));
        assert_eq!(size.args(), &[Value::Int(5)]);
        assert_eq!(size.prop("big"), Some(&Value::Bool(true)));
        assert_eq!(size.prop("scale").and_then(Value::as_float), Some(0.5));
        let zone = block.get("zone").unwrap();
        assert_eq!(zone.arg(0), Some(&Value::Null));
        assert_eq!(zone.child("name").unwrap().string(), Ok("Europe/London"));
        assert_eq!(
            zone.child("name").unwrap().place(),
            &Place {
                file: "config.kdl".into(),
                line: 8
            }
        );
        let last = block.get("last").unwrap();
        assert!(last.has_block() && last.children().is_empty());
        assert_eq!(last.place().to_string(), "inc/more.kdl:10");
        assert!(Block::decode("").unwrap().is_empty());
    }

    #[test]
    fn a_wrong_setting_is_a_problem_with_its_place() {
        let block =
            Block::decode("N\t0\tseconds\t\t0\n@\t3\tconfig.kdl\nA\t\tsyes\nN\t0\ttypo\t\t0\n@\t4\tconfig.kdl\n")
                .expect("decodes");
        let seconds = block.get("seconds").unwrap();
        assert_eq!(
            seconds.bool().unwrap_err().to_string(),
            "config.kdl:3: `seconds` takes true or false, not a string"
        );
        assert_eq!(
            seconds.int().unwrap_err().message,
            "`seconds` takes a whole number, not a string"
        );
        let unknown: Vec<String> = block.unknown(&["seconds"]).iter().map(ToString::to_string).collect();
        assert_eq!(
            unknown,
            ["config.kdl:4: `typo` is no key of this plugin's section; the keys are `seconds`"]
        );
        assert!(block.get("typo").unwrap().string().is_err(), "a key with no value");
        assert!(Block::decode("X\tnonsense\n").is_err());
    }
}
