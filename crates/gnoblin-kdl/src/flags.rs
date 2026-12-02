//! The one deviation from KDL 2.0: a bare `true` or `false` as an argument or a property value.
//!
//! KDL 2.0 writes booleans `#true` and `#false` and refuses the bare words (the `kdl` crate stops with "Expected identifier
//! string"). A config file is written by hand, so `config.kdl` accepts the bare words too: before the text goes to the parser,
//! each bare `true` or `false` that is a whole argument or property value is put in quotes, which makes it the string `"true"`
//! or `"false"`. Wherever a boolean is expected, [`crate::Scalar::flag`] turns that string into a boolean, and refuses every
//! other word; where a string is expected it is the string.
//!
//! The rewrite is narrow on purpose. It leaves alone:
//!
//! * anything inside a quoted, multi-line or raw string;
//! * comments: `//` and `/* */` (nested);
//! * a node name, a property name (`true=1`), and every longer word (`true-ish`, `falsey`);
//! * the keywords `#true`, `#false`, `#null`, which are not bare.
//!
//! A part commented out with a slashdash (`/-`) is still read by the parser, which refuses a bare `true` in it, so it is
//! rewritten like any other value; the parser then drops it.
//!
//! The rewritten text is longer, so every span the parser reports is mapped back to the file as written: a message points at the
//! original line and column ([`Rewritten::original`]).

/// One rewritten word: where it started in the original and how long it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edit {
    start: usize,
    len: usize,
}

/// The text to parse, and how to find a place in the original again.
#[derive(Debug)]
pub(crate) struct Rewritten {
    /// The text with each bare `true` or `false` value in quotes.
    pub(crate) text: String,
    edits: Vec<Edit>,
}

impl Rewritten {
    /// The offset in the original text of `offset` in [`Rewritten::text`]. An offset inside a quoted word maps into the word.
    pub(crate) fn original(&self, offset: usize) -> usize {
        let mut shift = 0;
        for edit in &self.edits {
            let start = edit.start + shift;
            let end = start + edit.len + 2;
            if offset <= start {
                break;
            }
            if offset < end {
                return edit.start + (offset - start - 1).min(edit.len);
            }
            shift += 2;
        }
        offset - shift
    }
}

fn is_newline(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r' | '\u{85}' | '\u{b}' | '\u{c}' | '\u{2028}' | '\u{2029}'
    )
}

fn is_space(character: char) -> bool {
    character.is_whitespace() && !is_newline(character)
}

/// The characters that end a bare word: spaces, newlines and the punctuation of KDL.
fn ends_word(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '\\' | '/' | '(' | ')' | '{' | '}' | ';' | '[' | ']' | '"' | '#' | '='
        )
}

/// Puts each bare `true` and `false` value of `text` in quotes.
pub(crate) fn rewrite(text: &str) -> Rewritten {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |index: usize| chars.get(index).map(|(_, character)| *character);
    let offset = |index: usize| chars.get(index).map_or(text.len(), |(offset, _)| *offset);
    let mut out = String::with_capacity(text.len() + 16);
    let mut edits = Vec::new();
    let mut copied = 0;
    let mut index = 0;
    // Whether the next word is a node's name: at the start, and after a newline, a `;`, a `{` or a `}`.
    let mut expect_name = true;
    while let Some(character) = at(index) {
        match character {
            '\u{feff}' if index == 0 => index += 1,
            _ if is_space(character) => index += 1,
            _ if is_newline(character) || character == ';' || character == '{' || character == '}' => {
                index += 1;
                expect_name = true;
            }
            '\\' => {
                // A line continuation: the backslash, spaces, an optional comment and one newline.
                index += 1;
                while at(index).is_some_and(is_space) {
                    index += 1;
                }
                if at(index) == Some('/') && at(index + 1) == Some('/') {
                    while at(index).is_some_and(|next| !is_newline(next)) {
                        index += 1;
                    }
                }
                if at(index) == Some('\r') && at(index + 1) == Some('\n') {
                    index += 1;
                }
                if at(index).is_some_and(is_newline) {
                    index += 1;
                }
            }
            '/' if at(index + 1) == Some('/') => {
                while at(index).is_some_and(|next| !is_newline(next)) {
                    index += 1;
                }
            }
            '/' if at(index + 1) == Some('*') => index = skip_block_comment(&at, index),
            '/' if at(index + 1) == Some('-') => index += 2,
            '(' => {
                // A type annotation: skip to its `)`, past any string inside it.
                index += 1;
                while let Some(next) = at(index) {
                    if next == ')' {
                        index += 1;
                        break;
                    }
                    index = if next == '"' {
                        skip_string(&at, index)
                    } else {
                        index + 1
                    };
                }
            }
            '"' => {
                index = skip_string(&at, index);
                expect_name = false;
            }
            '#' => {
                index = skip_hash_token(&at, index);
                expect_name = false;
            }
            _ if ends_word(character) => index += 1,
            _ => {
                let start = index;
                while at(index).is_some_and(|next| !ends_word(next)) {
                    index += 1;
                }
                let word = &text[offset(start)..offset(index)];
                let is_flag = word == "true" || word == "false";
                let is_property_name = at(index) == Some('=');
                if is_flag && !expect_name && !is_property_name {
                    out.push_str(&text[copied..offset(start)]);
                    out.push('"');
                    out.push_str(word);
                    out.push('"');
                    copied = offset(index);
                    edits.push(Edit {
                        start: offset(start),
                        len: word.len(),
                    });
                }
                expect_name = false;
            }
        }
    }
    out.push_str(&text[copied..]);
    Rewritten { text: out, edits }
}

/// The index after the `/* */` comment that starts at `index`, nested comments included.
fn skip_block_comment(at: &impl Fn(usize) -> Option<char>, mut index: usize) -> usize {
    let mut level = 0usize;
    while let Some(character) = at(index) {
        if character == '/' && at(index + 1) == Some('*') {
            level += 1;
            index += 2;
        } else if character == '*' && at(index + 1) == Some('/') {
            level -= 1;
            index += 2;
            if level == 0 {
                break;
            }
        } else {
            index += 1;
        }
    }
    index
}

/// The index after the `"…"` or `"""…"""` string that starts at `index`.
fn skip_string(at: &impl Fn(usize) -> Option<char>, mut index: usize) -> usize {
    let multi = at(index + 1) == Some('"') && at(index + 2) == Some('"');
    index += if multi { 3 } else { 1 };
    while let Some(character) = at(index) {
        match character {
            '\\' => index += 2,
            '"' if !multi => return index + 1,
            '"' if at(index + 1) == Some('"') && at(index + 2) == Some('"') => return index + 3,
            _ => index += 1,
        }
    }
    index
}

/// The index after the keyword (`#true`) or raw string (`#"…"#`) that starts at `index`.
fn skip_hash_token(at: &impl Fn(usize) -> Option<char>, mut index: usize) -> usize {
    let mut hashes = 0;
    while at(index) == Some('#') {
        hashes += 1;
        index += 1;
    }
    if at(index) != Some('"') {
        while at(index).is_some_and(|next| !ends_word(next)) {
            index += 1;
        }
        return index;
    }
    let multi = at(index + 1) == Some('"') && at(index + 2) == Some('"');
    let quotes = if multi { 3 } else { 1 };
    index += quotes;
    while at(index).is_some() {
        if (0..quotes).all(|step| at(index + step) == Some('"')) {
            let closing = index + quotes;
            if (0..hashes).all(|step| at(closing + step) == Some('#')) {
                return closing + hashes;
            }
        }
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewritten(text: &str) -> String {
        rewrite(text).text
    }

    #[test]
    fn a_bare_value_is_quoted_as_an_argument_and_as_a_property_value() {
        assert_eq!(rewritten("a true\n"), "a \"true\"\n");
        assert_eq!(rewritten("a x=false y=true\n"), "a x=\"false\" y=\"true\"\n");
        assert_eq!(
            rewritten("a 1 false {\n    b true\n}\n"),
            "a 1 \"false\" {\n    b \"true\"\n}\n"
        );
        assert_eq!(rewritten("a (flag)true\n"), "a (flag)\"true\"\n");
        assert_eq!(rewritten("a {\n    b true }\n"), "a {\n    b \"true\" }\n");
    }

    #[test]
    fn the_hash_keywords_and_longer_words_are_left_alone() {
        for text in ["a #true #false #null\n", "a true-ish falsey truer\n", "a \"true\"\n"] {
            assert_eq!(rewritten(text), text);
        }
    }

    #[test]
    fn a_node_name_and_a_property_name_are_left_alone() {
        assert_eq!(rewritten("true 1\nfalse\n"), "true 1\nfalse\n");
        assert_eq!(rewritten("a true=1\n"), "a true=1\n");
        assert_eq!(rewritten("a {\n    true\n}\n"), "a {\n    true\n}\n");
        assert_eq!(rewritten("a; true 1\n"), "a; true 1\n");
        assert_eq!(rewritten("/- true 1\n"), "/- true 1\n");
    }

    #[test]
    fn strings_raw_strings_and_multi_line_strings_are_left_alone() {
        for text in [
            "a \"x true y\"\n",
            "a \"say \\\" true\"\n",
            "a #\"x true \" false\"#\n",
            "a \"\"\"\n    true\n    false\n    \"\"\"\n",
            "a #\"\"\"\n    true \"\"\n    \"\"\"#\n",
        ] {
            assert_eq!(rewritten(text), text, "{text:?}");
        }
    }

    #[test]
    fn comments_are_left_alone() {
        for text in [
            "a 1 // true\nb\n",
            "a 1 /* true */ 2\n",
            "a /* x /* true */ false */ 1\n",
            "/* true\nfalse */ a\n",
        ] {
            assert_eq!(rewritten(text), text, "{text:?}");
        }
    }

    #[test]
    fn a_slashdashed_value_is_rewritten_because_the_parser_still_reads_it() {
        assert_eq!(rewritten("a /- true false\n"), "a /- \"true\" \"false\"\n");
        assert_eq!(rewritten("/- a true\nb true\n"), "/- a \"true\"\nb \"true\"\n");
    }

    #[test]
    fn a_line_continuation_keeps_the_node_going() {
        assert_eq!(rewritten("a 1 \\\n  true\n"), "a 1 \\\n  \"true\"\n");
    }

    #[test]
    fn offsets_map_back_to_the_original_text() {
        let text = "a true\nb x=false 7\n";
        let result = rewrite(text);
        assert_eq!(result.text, "a \"true\"\nb x=\"false\" 7\n");
        assert_eq!(
            result.original(result.text.find('b').expect("b")),
            text.find('b').expect("b")
        );
        assert_eq!(
            result.original(result.text.find('7').expect("7")),
            text.find('7').expect("7")
        );
        // The start and end of each rewritten word.
        assert_eq!(result.original(2), 2);
        assert_eq!(result.original(8), 6);
        assert_eq!(
            result.original(result.text.find("\"false\"").expect("false")),
            text.find("false").expect("false")
        );
    }
}
