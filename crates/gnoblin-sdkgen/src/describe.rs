//! The text of a member's documentation: its description, then what the schema says about its parameters, its range, unit and default,
//! the error codes it raises and its Rust example, as rustdoc writes them (`# Arguments`, `# Examples`).
//!
//! The description is the comment above the table ([`NamespaceDocs`]); everything else is in the catalog ([`Notes`]). The text this
//! module returns goes through the target's own comment writer, which escapes it.

use std::collections::BTreeMap;

use gnoblin_schema::{DefaultValue, Field, Notes, ObjectType, Property, Range};

use crate::docs::{NamespaceDocs, base_of};
use crate::text::{rust_ident, snake};

/// The name a parameter or a field has in Rust.
pub(crate) fn param_name(name: &str) -> String {
    rust_ident(&snake(name))
}

/// A number as the schema wrote it: `-1`, `0.5`, `10000`.
pub(crate) fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// A default as a reader sees it.
pub(crate) fn default_text(default: &DefaultValue) -> String {
    match default {
        DefaultValue::Bool(flag) => flag.to_string(),
        DefaultValue::Int(value) => value.to_string(),
        DefaultValue::Uint(value) => value.to_string(),
        DefaultValue::Double(value) => number(*value),
        DefaultValue::Text(text) => format!("\"{text}\""),
        DefaultValue::List(items) => format!("[{}]", items.iter().map(default_text).collect::<Vec<_>>().join(", ")),
    }
}

/// What the structured keys say, as sentences: `Range: -1 to 1. Unit: ms. Default: 0.` Empty when there is none.
pub(crate) fn facts(range: Option<Range>, unit: Option<&str>, default: Option<&DefaultValue>) -> String {
    let mut parts = Vec::new();
    if let Some(range) = range {
        parts.push(format!("Range: {} to {}.", number(range.min), number(range.max)));
    }
    if let Some(unit) = unit {
        parts.push(format!("Unit: {unit}."));
    }
    if let Some(default) = default {
        parts.push(format!("Default: `{}`.", default_text(default)));
    }
    parts.join(" ")
}

/// A description and the facts after it, as one paragraph.
fn described(description: &str, facts: &str) -> String {
    match (description.is_empty(), facts.is_empty()) {
        (_, true) => description.to_owned(),
        (true, false) => facts.to_owned(),
        (false, false) => format!("{description} {facts}"),
    }
}

/// The text of one parameter or field: its description and its facts.
pub(crate) fn param_text(description: &str, field: &Field) -> String {
    described(
        description,
        &facts(field.notes.range, field.notes.unit.as_deref(), field.default.as_ref()),
    )
}

/// Everything the schema says about a member of a class: the text its doc comment carries. Empty when the schema says nothing.
pub(crate) fn member_text(
    docs: &NamespaceDocs,
    objects: &BTreeMap<&str, &ObjectType>,
    class: &str,
    member: &str,
) -> String {
    let bases = |name: &str| base_of(objects, name);
    let description = docs.member(class, member, bases);
    let Some(object) = objects.get(class) else {
        return description.to_owned();
    };
    let params = |fields: &[Field], parameters: &mut Vec<(String, String)>| {
        for field in fields {
            let text = param_text(docs.child(class, member, &field.name, bases), field);
            if !text.is_empty() {
                parameters.push((param_name(&field.name), text));
            }
        }
    };
    let mut parameters: Vec<(String, String)> = Vec::new();
    let notes: Option<&Notes>;
    let own_facts: String;
    if let Some(method) = object.methods.iter().find(|method| method.name == member) {
        params(&method.params, &mut parameters);
        notes = Some(&method.notes);
        own_facts = String::new();
    } else if let Some(signal) = object.signals.iter().find(|signal| signal.name == member) {
        params(&signal.fields, &mut parameters);
        notes = Some(&signal.notes);
        own_facts = String::new();
    } else if let Some(property) = object.properties.iter().find(|property| property.name == member) {
        notes = Some(&property.notes);
        own_facts = property_facts(property);
    } else {
        return description.to_owned();
    }
    let notes = notes.map_or_else(Notes::default, Clone::clone);
    render(&described(description, &own_facts), &parameters, &notes)
}

/// The facts of a property: its range, unit and default.
pub(crate) fn property_facts(property: &Property) -> String {
    facts(
        property.notes.range,
        property.notes.unit.as_deref(),
        property.default.as_ref(),
    )
}

/// The description, then the parameters, the codes raised and the example, under rustdoc's headings.
fn render(description: &str, params: &[(String, String)], notes: &Notes) -> String {
    let mut blocks: Vec<String> = Vec::new();
    if !description.is_empty() {
        blocks.push(description.to_owned());
    }
    let raises: Vec<String> = notes.raises.iter().map(|code| format!("`{code}`")).collect();
    let example = notes
        .example
        .as_ref()
        .and_then(|example| example.rust.as_deref())
        .map(|code| format!("```rust,ignore\n{}\n```", code.trim_end()));
    if !params.is_empty() {
        let items: Vec<String> = params
            .iter()
            .map(|(name, text)| format!("* `{name}`: {text}"))
            .collect();
        blocks.push(format!("# Arguments\n\n{}", items.join("\n")));
    }
    if !raises.is_empty() {
        blocks.push(format!("Fails with the code {}.", or_list(&raises)));
    }
    if let Some(example) = example {
        blocks.push(format!("# Examples\n\n{example}"));
    }
    blocks.join("\n\n")
}

/// `a`, `a` or `b`, `a`, `b` or `c`.
fn or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_schema::SchemaExample;

    #[test]
    fn numbers_drop_a_needless_decimal_point() {
        assert_eq!(number(-1.0), "-1");
        assert_eq!(number(0.5), "0.5");
        assert_eq!(number(10000.0), "10000");
    }

    #[test]
    fn facts_read_as_sentences() {
        let facts = facts(
            Some(Range { min: -1.0, max: 1.0 }),
            Some("ms"),
            Some(&DefaultValue::Bool(true)),
        );
        assert_eq!(facts, "Range: -1 to 1. Unit: ms. Default: `true`.");
        assert_eq!(super::facts(None, None, None), "");
    }

    #[test]
    fn a_member_is_written_under_rustdoc_headings() {
        let notes = Notes {
            raises: vec!["denied".to_owned(), "not_found".to_owned()],
            example: Some(SchemaExample {
                rust: Some("m.reset(\"speed\")?;".to_owned()),
                ..SchemaExample::default()
            }),
            ..Notes::default()
        };
        let params = [("name".to_owned(), "A setting.".to_owned())];
        assert_eq!(
            render("Resets.", &params, &notes),
            "Resets.\n\n# Arguments\n\n* `name`: A setting.\n\nFails with the code `denied` or `not_found`.\n\n# Examples\n\n```rust,ignore\nm.reset(\"speed\")?;\n```"
        );
        assert_eq!(render("Resets.", &[], &Notes::default()), "Resets.");
    }
}
