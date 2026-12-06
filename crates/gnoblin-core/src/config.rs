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
//! (`enabled`, `path`) are not in it. A setting that is wrong is a [`Problem`] with the file and line; the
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
//!     match block.get("format").map(|found| found.map(|node| node.string())) {
//!         Ok(Some(Ok(format))) => g.log(&format!("clock: {format}")),
//!         Ok(Some(Err(problem))) | Err(problem) => g.report_config(&problem),
//!         Ok(None) => g.log("clock: the default format"),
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

    /// The child `name`, a setting written once: [`Block::get`] for a child. `Ok(None)` when it is not written.
    ///
    /// # Errors
    ///
    /// The child is written twice, at the line of the second; the message names both lines.
    pub fn child(&self, name: &str) -> Result<Option<&Node>, Problem> {
        once(&self.children, name, &format!("`{}`", self.name))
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

    /// The key `name` of this entry, written as a property (`terminal binding="Super+Return"`) or as a child
    /// (`terminal { binding "Super+Return" }`); the two forms may be mixed in one entry. `Ok(None)` when it is not written.
    ///
    /// # Errors
    ///
    /// The key is written twice (two properties, two children, or one of each), at the line of the second; the message names
    /// both lines.
    pub fn key(&self, name: &str) -> Result<Option<Key<'_>>, Problem> {
        let mut found: Option<Key<'_>> = None;
        let props = self
            .props
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| Key::Prop {
                entry: self,
                name: name.to_owned(),
                value,
            });
        let children = self.children.iter().filter(|child| child.name == name).map(Key::Child);
        for key in props.chain(children) {
            if let Some(first) = &found {
                return Err(twice(name, &format!("`{}`", self.name), first.place(), key.place()));
            }
            found = Some(key);
        }
        Ok(found)
    }

    /// A problem for each property and child whose name is not in `known`: [`Node::unknown`] with the properties too.
    #[must_use]
    pub fn unknown_keys(&self, known: &[&str]) -> Vec<Problem> {
        let names = known
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut problems: Vec<Problem> = self
            .props
            .iter()
            .filter(|(key, _)| !known.contains(&key.as_str()))
            .map(|(key, _)| self.problem(format!("`{key}` is no key of `{}`; the keys are {names}", self.name)))
            .collect();
        problems.extend(self.unknown(known));
        problems
    }
}

/// One key of an entry, as [`Node::key`] found it: a property of the entry or a child node.
#[derive(Clone, Debug)]
pub enum Key<'a> {
    /// `name=value` on the entry.
    Prop {
        /// The entry it is written on, whose place it has.
        entry: &'a Node,
        /// The key's name.
        name: String,
        /// Its value.
        value: &'a Value,
    },
    /// `name value…` as a child of the entry.
    Child(&'a Node),
}

impl Key<'_> {
    /// Where it is written: a property's place is its entry's.
    #[must_use]
    pub fn place(&self) -> &Place {
        match self {
            Key::Prop { entry, .. } => entry.place(),
            Key::Child(node) => node.place(),
        }
    }

    /// A [`Problem`] at its place.
    #[must_use]
    pub fn problem(&self, message: impl Into<String>) -> Problem {
        match self {
            Key::Prop { entry, .. } => entry.problem(message),
            Key::Child(node) => node.problem(message),
        }
    }

    fn prop(&self, wanted: &str) -> Result<&Value, Problem> {
        match self {
            Key::Prop { value, .. } => Ok(value),
            Key::Child(node) => node.single(wanted),
        }
    }

    fn wrong(&self, wanted: &str, value: &Value) -> Problem {
        let name = match self {
            Key::Prop { name, .. } => name.as_str(),
            Key::Child(node) => node.name(),
        };
        self.problem(format!("`{name}` takes {wanted}, not {}", value.kind()))
    }

    /// The boolean.
    ///
    /// # Errors
    ///
    /// The value is of another kind, or a child has more than one value.
    pub fn bool(&self) -> Result<bool, Problem> {
        let value = self.prop("true or false")?;
        value.as_bool().ok_or_else(|| self.wrong("true or false", value))
    }

    /// The whole number.
    ///
    /// # Errors
    ///
    /// As [`Key::bool`].
    pub fn int(&self) -> Result<i64, Problem> {
        let value = self.prop("a whole number")?;
        value.as_int().ok_or_else(|| self.wrong("a whole number", value))
    }

    /// The number (a whole number is a number too).
    ///
    /// # Errors
    ///
    /// As [`Key::bool`].
    pub fn float(&self) -> Result<f64, Problem> {
        let value = self.prop("a number")?;
        value.as_float().ok_or_else(|| self.wrong("a number", value))
    }

    /// The string.
    ///
    /// # Errors
    ///
    /// As [`Key::bool`].
    pub fn string(&self) -> Result<String, Problem> {
        let value = self.prop("a string")?;
        value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| self.wrong("a string", value))
    }

    /// A program and its arguments. As a child, each string is one word exactly as written (`command "prog" "a b"`); as a
    /// property, the one string is split into words by the shell's rules (`command="prog 'a b'"`): spaces separate words,
    /// single and double quotes keep spaces in one word, and a backslash takes the next character as it is. No shell runs, so
    /// `$HOME`, `~`, globs and pipes are words like any other.
    ///
    /// # Errors
    ///
    /// No word, a value that is not a string, or an unclosed quote.
    pub fn words(&self) -> Result<Vec<String>, Problem> {
        match self {
            Key::Child(node) => node.strings(),
            Key::Prop { value, .. } => {
                let text = value.as_str().ok_or_else(|| self.wrong("a string", value))?;
                let words = split_words(text).map_err(|why| self.problem(why))?;
                if words.is_empty() {
                    return Err(self.problem("the command has no word"));
                }
                Ok(words)
            }
        }
    }
}

/// Splits `text` into words by the shell's rules, running no shell: see [`Key::words`].
///
/// # Errors
///
/// A quote is not closed, or the text ends in a lone backslash.
pub fn split_words(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        match character {
            ' ' | '\t' | '\n' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(other) => word.push(other),
                        None => return Err(format!("a ' is not closed in {text:?}")),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(next @ ('"' | '\\' | '$' | '`')) => word.push(next),
                            Some(next) => {
                                word.push('\\');
                                word.push(next);
                            }
                            None => return Err(format!("a \" is not closed in {text:?}")),
                        },
                        Some(other) => word.push(other),
                        None => return Err(format!("a \" is not closed in {text:?}")),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(next) => word.push(next),
                    None => return Err(format!("{text:?} ends in a lone backslash")),
                }
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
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

    /// The key `name`, a setting written once. A later file that writes it again replaces it (`config.kdl` over a drop-in it
    /// includes); written twice in one stretch of one file, the two are both here and neither is taken. `Ok(None)` when it is
    /// not written. A key that is a list of entries (`workspace "a"`, `workspace "b"`) is read with [`Block::all`].
    ///
    /// # Errors
    ///
    /// The key is written twice, at the line of the second; the message names both lines.
    pub fn get(&self, name: &str) -> Result<Option<&Node>, Problem> {
        once(&self.nodes, name, "this plugin's section")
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

/// The one node called `name` among `nodes`, the keys of `within`: a setting written once.
fn once<'a>(nodes: &'a [Node], name: &str, within: &str) -> Result<Option<&'a Node>, Problem> {
    let mut found = nodes.iter().filter(|node| node.name == name);
    let Some(first) = found.next() else {
        return Ok(None);
    };
    match found.next() {
        None => Ok(Some(first)),
        Some(second) => Err(twice(name, within, first.place(), second.place())),
    }
}

/// The problem of the setting `name` of `within` written at `first` and again at `second`, placed at `second`.
fn twice(name: &str, within: &str, first: &Place, second: &Place) -> Problem {
    Problem {
        file: second.file.clone(),
        line: second.line,
        message: format!("`{name}` of {within} is written twice, at {first} and {second}; write it once"),
    }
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
    use super::{Block, Place, Value, split_words};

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
        assert_eq!(block.get("format").unwrap().unwrap().string(), Ok("%H:%M\tsharp"));
        let size = block.get("size").unwrap().unwrap();
        assert_eq!(size.ty(), Some("u8"));
        assert_eq!(size.args(), &[Value::Int(5)]);
        assert_eq!(size.prop("big"), Some(&Value::Bool(true)));
        assert_eq!(size.prop("scale").and_then(Value::as_float), Some(0.5));
        let zone = block.get("zone").unwrap().unwrap();
        assert_eq!(zone.arg(0), Some(&Value::Null));
        assert_eq!(zone.child("name").unwrap().unwrap().string(), Ok("Europe/London"));
        assert_eq!(
            zone.child("name").unwrap().unwrap().place(),
            &Place {
                file: "config.kdl".into(),
                line: 8
            }
        );
        let last = block.get("last").unwrap().unwrap();
        assert_eq!(block.get("nothing"), Ok(None));
        assert!(last.has_block() && last.children().is_empty());
        assert_eq!(last.place().to_string(), "inc/more.kdl:10");
        assert!(Block::decode("").unwrap().is_empty());
    }

    #[test]
    fn a_wrong_setting_is_a_problem_with_its_place() {
        let block =
            Block::decode("N\t0\tseconds\t\t0\n@\t3\tconfig.kdl\nA\t\tsyes\nN\t0\ttypo\t\t0\n@\t4\tconfig.kdl\n")
                .expect("decodes");
        let seconds = block.get("seconds").unwrap().unwrap();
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
        assert!(
            block.get("typo").unwrap().unwrap().string().is_err(),
            "a key with no value"
        );
        assert!(Block::decode("X\tnonsense\n").is_err());
    }

    #[test]
    fn a_key_is_read_from_a_property_or_a_child_and_written_twice_is_a_problem() {
        // terminal binding="Super+Return" command="foot -e 'top -d 1'" { trigger "release" }   (line 2)
        // lock { binding "Super+Escape"; command "swaylock" "-f" }                               (lines 3-5)
        // twice binding="a" { binding "b" }                                                      (lines 6-8)
        let block = Block::decode(
            "N\t0\tterminal\t\t1\n@\t2\tconfig.kdl\nP\tbinding\t\tsSuper+Return\nP\tcommand\t\tsfoot -e 'top -d 1'\n\
             N\t1\ttrigger\t\t0\n@\t2\tconfig.kdl\nA\t\tsrelease\n\
             N\t0\tlock\t\t1\n@\t3\tconfig.kdl\nN\t1\tbinding\t\t0\n@\t4\tconfig.kdl\nA\t\tsSuper+Escape\n\
             N\t1\tcommand\t\t0\n@\t5\tconfig.kdl\nA\t\tsswaylock\nA\t\ts-f\n\
             N\t0\ttwice\t\t1\n@\t6\tconfig.kdl\nP\tbinding\t\tsa\nN\t1\tbinding\t\t0\n@\t7\tconfig.kdl\nA\t\tsb\n",
        )
        .expect("decodes");
        let terminal = block.get("terminal").unwrap().unwrap();
        assert_eq!(
            terminal.key("binding").unwrap().unwrap().string().unwrap(),
            "Super+Return"
        );
        assert_eq!(
            terminal.key("command").unwrap().unwrap().words().unwrap(),
            ["foot", "-e", "top -d 1"]
        );
        assert_eq!(
            terminal.key("trigger").unwrap().unwrap().string().unwrap(),
            "release",
            "mixed forms"
        );
        assert!(terminal.key("enable").unwrap().is_none());
        assert!(terminal.unknown_keys(&["binding", "command", "trigger"]).is_empty());
        assert_eq!(
            terminal.unknown_keys(&["binding", "trigger"])[0].to_string(),
            "config.kdl:2: `command` is no key of `terminal`; the keys are `binding`, `trigger`"
        );
        let lock = block.get("lock").unwrap().unwrap();
        assert_eq!(
            lock.key("command").unwrap().unwrap().words().unwrap(),
            ["swaylock", "-f"]
        );
        let twice = block.get("twice").unwrap().unwrap().key("binding").unwrap_err();
        assert_eq!(
            twice.to_string(),
            "config.kdl:7: `binding` of `twice` is written twice, at config.kdl:6 and config.kdl:7; write it once"
        );
    }

    #[test]
    fn a_setting_written_twice_is_a_problem_naming_both_lines_and_a_list_reads_both() {
        // radius 5            (line 2)
        // radius 10           (line 3)
        // workspace "a"       (line 4)
        // workspace "b"       (line 5)
        // rule { mode "hover"; mode "click" }   (lines 6-8)
        let block = Block::decode(
            "N\t0\tradius\t\t0\n@\t2\tconfig.kdl\nA\t\ti5\n\
             N\t0\tradius\t\t0\n@\t3\tconfig.kdl\nA\t\ti10\n\
             N\t0\tworkspace\t\t0\n@\t4\tconfig.kdl\nA\t\tsa\n\
             N\t0\tworkspace\t\t0\n@\t5\tconfig.kdl\nA\t\tsb\n\
             N\t0\trule\t\t1\n@\t6\tconfig.kdl\n\
             N\t1\tmode\t\t0\n@\t7\tconfig.kdl\nA\t\tshover\n\
             N\t1\tmode\t\t0\n@\t8\tconfig.kdl\nA\t\tsclick\n",
        )
        .expect("decodes");
        assert_eq!(
            block.get("radius").unwrap_err().to_string(),
            "config.kdl:3: `radius` of this plugin's section is written twice, at config.kdl:2 and config.kdl:3; write it once"
        );
        let radii: Vec<i64> = block.all("radius").map(|node| node.int().unwrap()).collect();
        assert_eq!(radii, [5, 10]);
        let workspaces: Vec<&str> = block.all("workspace").map(|node| node.string().unwrap()).collect();
        assert_eq!(workspaces, ["a", "b"]);
        let rule = block.get("rule").unwrap().unwrap();
        assert_eq!(
            rule.child("mode").unwrap_err().to_string(),
            "config.kdl:8: `mode` of `rule` is written twice, at config.kdl:7 and config.kdl:8; write it once"
        );
        assert_eq!(
            rule.key("mode").unwrap_err().to_string(),
            "config.kdl:8: `mode` of `rule` is written twice, at config.kdl:7 and config.kdl:8; write it once"
        );
        assert_eq!(rule.children_named("mode").count(), 2);
    }

    #[test]
    fn a_command_property_is_split_into_words_as_a_shell_would_without_one() {
        assert_eq!(
            split_words("brightnessctl set 5%+").unwrap(),
            ["brightnessctl", "set", "5%+"]
        );
        assert_eq!(
            split_words("foot -T \"auto start\"").unwrap(),
            ["foot", "-T", "auto start"]
        );
        assert_eq!(
            split_words("sh -c 'echo $HOME | wc'").unwrap(),
            ["sh", "-c", "echo $HOME | wc"]
        );
        assert_eq!(split_words(r#"a\ b "c\"d" ''"#).unwrap(), ["a b", "c\"d", ""]);
        assert_eq!(split_words("  ").unwrap(), Vec::<String>::new());
        assert!(split_words("foot 'open").is_err());
        assert!(split_words("foot \"open").is_err());
    }
}
