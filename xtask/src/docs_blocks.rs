//! The Rust examples of a documentation page: every fenced code block whose info string starts with `rust`.
//!
//! ````text
//! ```rust skip="needs a running session"
//! ...
//! ```
//! ````
//!
//! `cargo xtask docs-examples` checks each example against the SDK. This module is the one reader of the grammar on the Rust side;
//! the rules:
//!
//! - a block may sit anywhere on the page, also indented inside a list item; the indentation of its fence is taken off its lines;
//! - a block inside another fenced block (a ```` ```text ```` block that shows Markdown) is not an example;
//! - the `rust` fence may carry `skip="reason"`, which keeps the example on the page and out of the check; the reason is required.

use std::fmt;

/// The word that opens the fence of an example.
const RUST: &str = "rust";

/// A Rust example of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    /// The page, relative to the repository (`docs/guides/shortcuts.md`).
    pub page: String,
    /// The line of the opening fence, counted from 1. A line `n` of the code is line `fence_line + n` of the page.
    pub fence_line: usize,
    pub code: String,
    /// Why the example is not checked, when it is not.
    pub skip: Option<String>,
}

/// A problem with the markup of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkupProblem {
    pub page: String,
    pub line: usize,
    pub message: String,
}

impl fmt::Display for MarkupProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.page, self.line, self.message)
    }
}

/// What the info string of a Rust fence says after the language: nothing, or `skip="reason"`.
fn parse_meta(meta: &str) -> Result<Option<String>, String> {
    let meta = meta.trim();
    if meta.is_empty() {
        return Ok(None);
    }
    let Some(reason) = meta.strip_prefix("skip=\"").and_then(|rest| rest.strip_suffix('"')) else {
        return Err(format!(
            "the fence says `{meta}`, and the only option is skip=\"reason\""
        ));
    };
    if reason.trim().is_empty() || reason.contains('"') {
        return Err("skip=\"reason\" needs a reason that says why the example is not checked".to_owned());
    }
    Ok(Some(reason.to_owned()))
}

/// Where a fence opens: its indentation, its marker and the text after it, or `None` when the line is not a fence.
fn fence_open(line: &str) -> Option<(usize, &str, &str)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    let width = trimmed.chars().take_while(|c| *c == '`' || *c == '~').count();
    let marker = &trimmed[..width];
    let valid = width >= 3 && marker.chars().all(|c| c == marker.chars().next().unwrap_or('`'));
    valid.then(|| (indent, marker, trimmed[width..].trim()))
}

/// The Rust examples in `text`, and the mistakes in their markup.
pub fn examples(page: &str, text: &str) -> (Vec<Example>, Vec<MarkupProblem>) {
    let mut found = Vec::new();
    let mut problems = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let Some((indent, marker, info)) = fence_open(lines[index]) else {
            index += 1;
            continue;
        };
        let fence_line = index + 1;
        let (word, meta) = info.split_once(char::is_whitespace).unwrap_or((info, ""));
        let mut code = String::new();
        index += 1;
        let mut ended = false;
        while index < lines.len() {
            let line = lines[index];
            index += 1;
            if line.trim() == marker {
                ended = true;
                break;
            }
            let strip = line.len() - line.trim_start().len();
            code.push_str(&line[strip.min(indent)..]);
            code.push('\n');
        }
        if word != RUST {
            continue;
        }
        if !ended {
            problems.push(MarkupProblem {
                page: page.to_owned(),
                line: fence_line,
                message: "the code block is not closed".to_owned(),
            });
            continue;
        }
        let skip = match parse_meta(meta) {
            Ok(skip) => skip,
            Err(message) => {
                problems.push(MarkupProblem {
                    page: page.to_owned(),
                    line: fence_line,
                    message,
                });
                None
            }
        };
        found.push(Example {
            page: page.to_owned(),
            fence_line,
            code,
            skip,
        });
    }
    (found, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_gives_its_example_with_the_line_of_its_fence() {
        let text = "# Title\n\n```rust skip=\"needs a session\"\nlet a = 1;\n```\n\nAfter.\n";
        let (found, problems) = examples("a.md", text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].fence_line, 3);
        assert_eq!(found[0].code, "let a = 1;\n");
        assert_eq!(found[0].skip.as_deref(), Some("needs a session"));
    }

    #[test]
    fn an_indented_block_loses_the_indentation_of_its_fence() {
        let text = "- item\n\n  ```rust\n  fn a() {\n      b();\n  }\n  ```\n";
        let (found, problems) = examples("a.md", text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(found[0].code, "fn a() {\n    b();\n}\n");
    }

    #[test]
    fn blocks_of_other_languages_and_a_rust_fence_inside_them_are_ignored() {
        let text = "```kdl\nx\n```\n````text\n```rust\nz\n```\n````\n```rust\ny\n```\n";
        let (found, problems) = examples("a.md", text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].fence_line, found[0].code.as_str()), (9, "y\n"));
    }

    #[test]
    fn an_unknown_option_an_empty_reason_and_an_unclosed_block_are_problems() {
        let option = "```rust title=\"x\"\nz\n```\n";
        assert!(examples("a.md", option).1[0].message.contains("only option"));
        let empty = "```rust skip=\"\"\nz\n```\n";
        assert!(examples("a.md", empty).1[0].message.contains("needs a reason"));
        let open = "```rust\nz\n";
        assert!(examples("a.md", open).1[0].message.contains("not closed"));
    }
}
