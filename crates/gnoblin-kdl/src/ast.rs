//! The document tree: the `kdl` crate's nodes with every part tied to a [`Span`], and owned by this crate so the merge
//! can change them.

use kdl::{KdlDocument, KdlNode, KdlValue};

use crate::diagnostic::Diagnostic;
use crate::flags::{self, Rewritten};
use crate::source::{FileId, Span};

/// A KDL value.
#[derive(Clone, Debug, PartialEq)]
pub enum Scalar {
    /// `#null`.
    Null,
    /// `#true` or `#false`.
    Bool(bool),
    /// A bare `true` or `false`, written without the `#`: a boolean like [`Scalar::Bool`] wherever one is read, and for a plugin
    /// until its phase-2 typed `Config` checks it. A quoted `"true"` is a [`Scalar::Str`] and is never cast.
    Bare(bool),
    /// A whole number. KDL numbers are 128 bit; a document value is 64 bit and the lowering says so when one does not fit.
    Int(i128),
    /// A number with a fraction or an exponent.
    Float(f64),
    /// A string.
    Str(String),
}

impl Scalar {
    /// The word a message uses for the kind of value.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Scalar::Null => "`#null`",
            Scalar::Bool(_) | Scalar::Bare(_) => "a boolean",
            Scalar::Int(_) => "an integer",
            Scalar::Float(_) => "a number",
            Scalar::Str(_) => "a string",
        }
    }

    /// The value as the text a key is compared by: `"1"` and `1` are the same key.
    #[must_use]
    pub fn key_text(&self) -> String {
        match self {
            Scalar::Null => "#null".to_owned(),
            Scalar::Bool(flag) | Scalar::Bare(flag) => flag.to_string(),
            Scalar::Int(number) => number.to_string(),
            Scalar::Float(number) => number.to_string(),
            Scalar::Str(text) => text.clone(),
        }
    }

    /// The string, if this is one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Scalar::Str(text) => Some(text),
            _ => None,
        }
    }

    /// The boolean, if this is one.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Scalar::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    /// The boolean this value is where a boolean is expected: `#true` or `#false`, or a bare `true` or `false`. A quoted
    /// `"true"` is a string and is refused, as is anything else; the error says what is accepted.
    ///
    /// # Errors
    ///
    /// A message of the form `expected true or false, not "yes"`.
    pub fn flag(&self) -> Result<bool, String> {
        match self {
            Scalar::Bool(flag) | Scalar::Bare(flag) => Ok(*flag),
            Scalar::Str(text) if text == "true" || text == "false" => Err(format!(
                "expected true or false; \"{text}\" in quotes is a string, write {text}"
            )),
            other => Err(format!("expected true or false, not {}", other.quoted())),
        }
    }

    /// The value as a message writes it.
    fn quoted(&self) -> String {
        match self {
            Scalar::Null => "`#null`".to_owned(),
            Scalar::Bool(flag) => format!("`#{flag}`"),
            Scalar::Bare(flag) => flag.to_string(),
            Scalar::Int(number) => number.to_string(),
            Scalar::Float(number) => number.to_string(),
            Scalar::Str(text) => format!("\"{text}\""),
        }
    }
}

/// A positional argument.
#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    /// The value.
    pub value: Scalar,
    /// A type annotation, as in `(chord)"Print"`.
    pub ty: Option<String>,
    /// Where it is written.
    pub span: Span,
}

/// A `name=value` property.
#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    /// The name.
    pub name: String,
    /// The value.
    pub value: Scalar,
    /// A type annotation on the value.
    pub ty: Option<String>,
    /// Where the whole `name=value` is written.
    pub span: Span,
}

/// One node. Its span starts at its first character, which is where a message points.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// The node name.
    pub name: String,
    /// A type annotation on the name, as in `(chord)"Print" { }`.
    pub ty: Option<String>,
    /// Where the node is written, including its children.
    pub span: Span,
    /// Positional arguments, in order.
    pub args: Vec<Arg>,
    /// Properties, in order. A later property of the same name has replaced an earlier one.
    pub props: Vec<Prop>,
    /// The child block: `None` for a node with no braces, `Some` (possibly empty) for one with.
    pub children: Option<Vec<Node>>,
    /// Where the node stands in the document as written, with every include expanded in place: a node written later has a
    /// higher number. A merge keeps the number of the node that stays (the first of two blocks, the later of two leaves), so a
    /// consumer that has to apply nodes in the order they were written can sort by it.
    pub order: usize,
}

impl Node {
    /// The property of this name.
    #[must_use]
    pub fn prop(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|prop| prop.name == name)
    }

    /// The first child of this name.
    #[must_use]
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.as_ref()?.iter().find(|child| child.name == name)
    }

    /// The children, empty for a node with no block.
    #[must_use]
    pub fn kids(&self) -> &[Node] {
        self.children.as_deref().unwrap_or(&[])
    }
}

/// Converts a parsed document of `file` into nodes.
fn convert(document: &KdlDocument, file: FileId, map: &Rewritten) -> Vec<Node> {
    document
        .nodes()
        .iter()
        .map(|node| convert_node(node, file, map))
        .collect()
}

/// The span of the `len` bytes at `offset` of the parsed text, as the file wrote them.
fn span_of(file: FileId, map: &Rewritten, offset: usize, len: usize) -> Span {
    let start = map.original(offset);
    let end = map.original(offset + len);
    Span {
        file,
        start,
        len: end.saturating_sub(start),
    }
}

fn scalar(value: &KdlValue, bare: bool) -> Scalar {
    match value {
        // A bare `true` or `false`, which the pre-pass quoted.
        KdlValue::String(text) if bare => Scalar::Bare(text == "true"),
        KdlValue::String(text) => Scalar::Str(text.clone()),
        KdlValue::Integer(number) => Scalar::Int(*number),
        KdlValue::Float(number) => Scalar::Float(*number),
        KdlValue::Bool(flag) => Scalar::Bool(*flag),
        KdlValue::Null => Scalar::Null,
    }
}

fn convert_node(node: &KdlNode, file: FileId, map: &Rewritten) -> Node {
    let mut args = Vec::new();
    let mut props: Vec<Prop> = Vec::new();
    for entry in node.entries() {
        let ty = entry.ty().map(|ty| ty.value().to_owned());
        let span = span_of(file, map, entry.span().offset(), entry.span().len());
        let bare = map.rewrote_within(entry.span().offset(), entry.span().len());
        match entry.name() {
            None => args.push(Arg {
                value: scalar(entry.value(), bare),
                ty,
                span,
            }),
            Some(name) => {
                let prop = Prop {
                    name: name.value().to_owned(),
                    value: scalar(entry.value(), bare),
                    ty,
                    span,
                };
                match props.iter_mut().find(|existing| existing.name == prop.name) {
                    // KDL: the last of two properties with one name is the one that counts.
                    Some(existing) => *existing = prop,
                    None => props.push(prop),
                }
            }
        }
    }
    Node {
        name: node.name().value().to_owned(),
        ty: node.ty().map(|ty| ty.value().to_owned()),
        span: span_of(file, map, node.span().offset(), node.span().len()),
        args,
        props,
        children: node.children().map(|children| convert(children, file, map)),
        order: 0,
    }
}

/// Parses `text` (the content of `file`) into nodes, or one error for each problem the parser found.
pub(crate) fn parse(text: &str, file: FileId) -> Result<Vec<Node>, Vec<Diagnostic>> {
    let map = flags::rewrite(text);
    match map.text.parse::<KdlDocument>() {
        Ok(document) => Ok(convert(&document, file, &map)),
        Err(error) => {
            let mut found: Vec<Diagnostic> = error
                .diagnostics
                .iter()
                .map(|diagnostic| {
                    let mut message = diagnostic.message.clone().unwrap_or_else(|| "syntax error".to_owned());
                    if let Some(label) = &diagnostic.label
                        && label != "here"
                    {
                        message.push_str(&format!(" ({label})"));
                    }
                    if let Some(help) = &diagnostic.help {
                        message.push_str(&format!(". {help}"));
                    }
                    Diagnostic::error(
                        Some(span_of(file, &map, diagnostic.span.offset(), diagnostic.span.len())),
                        message,
                    )
                })
                .collect();
            if found.is_empty() {
                found.push(Diagnostic::error(
                    Some(Span { file, start: 0, len: 0 }),
                    "syntax error".to_owned(),
                ));
            }
            Err(found)
        }
    }
}
