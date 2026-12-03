//! The one deviation from KDL 2.0: a bare `true` or `false` as an argument or a property value.
//!
//! KDL 2.0 writes booleans `#true` and `#false` and refuses the bare words (the `kdl` crate stops with "Expected identifier
//! string"). A config file is written by hand, so `config.kdl` accepts the bare words too: before the text goes to the parser,
//! each bare `true` or `false` that is a whole argument or property value is put in quotes so the parser takes it, and the
//! tree records that it was bare ([`crate::Scalar::Bare`]). A bare word is a boolean, as `#true` is; a quoted `"true"` is a
//! string and is never cast. Wherever a boolean is expected, [`crate::Scalar::flag`] accepts the bare words and the hash
//! keywords and refuses every other value, a quoted `"true"` included.
//!
//! The rewrite is narrow on purpose. It leaves alone:
//!
//! * anything inside a quoted, multi-line or raw string;
//! * comments: `//` and `/* */` (nested);
//! * a node name, a property name (`true=1`), and every longer word (`true-ish`, `falsey`);
//! * the keywords `#true`, `#false`, `#null`, which are not bare.
//!
//! A part commented out with a slashdash (`/-`) is still read by the parser, which refuses a bare `true` in it, so it is
//! rewritten like any other value; the parser then drops it. A slashdash may be followed by a newline, and the word after it
//! is read as what it would have been without the slashdash.
//!
//! The rewritten text is two bytes longer for each word, so every span the parser reports is mapped back to the file as written:
//! a message points at the original line and column ([`Rewritten::original`]).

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
    /// The offset in the original text of `offset` in [`Rewritten::text`]. An offset inside a rewritten word maps into the word.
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

    /// Whether a bare word was put in quotes inside the `len` bytes at `offset` of [`Rewritten::text`]: the entry that spans
    /// them has a bare `true` or `false` for its value.
    pub(crate) fn rewrote_within(&self, offset: usize, len: usize) -> bool {
        let end = offset + len;
        self.edits.iter().enumerate().any(|(index, edit)| {
            let start = edit.start + 2 * index;
            let word_end = start + edit.len + 2;
            // The word is the value of the entry, which is the last thing it holds: only space or comments may follow it.
            start >= offset && word_end <= end && self.text[word_end..end].trim().is_empty()
        })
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

/// What the next word of the text is, as far as the rewrite needs to know.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    /// A node's name: at the start, and after a newline, a `;`, a `{` or a `}`.
    Name,
    /// An argument or a property value.
    Entry,
    /// A name or an entry that follows a `/-`, with only space, comments and newlines between: such a newline does not end
    /// the node, and the word is what it would have been without the slashdash.
    Slashdashed(Part),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Name,
    Entry,
}

impl Next {
    fn slashdashed(self) -> Self {
        match self {
            Next::Name => Next::Slashdashed(Part::Name),
            Next::Entry => Next::Slashdashed(Part::Entry),
            slashed @ Next::Slashdashed(_) => slashed,
        }
    }

    /// Something that is not space, a comment or a newline has come: the slashdash, if any, is over.
    fn settled(self) -> Self {
        match self {
            Next::Slashdashed(Part::Name) => Next::Name,
            Next::Slashdashed(Part::Entry) => Next::Entry,
            plain => plain,
        }
    }

    fn newline(self) -> Self {
        match self {
            Next::Slashdashed(_) => self,
            _ => Next::Name,
        }
    }

    fn is_name(self) -> bool {
        matches!(self, Next::Name | Next::Slashdashed(Part::Name))
    }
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
    let mut next = Next::Name;
    while let Some(character) = at(index) {
        match character {
            '\u{feff}' if index == 0 => index += 1,
            _ if is_space(character) => index += 1,
            _ if is_newline(character) => {
                index += 1;
                next = next.newline();
            }
            ';' | '{' | '}' => {
                index += 1;
                next = Next::Name;
            }
            '\\' => index = skip_continuation(&at, index).0,
            '/' if at(index + 1) == Some('/') => {
                while at(index).is_some_and(|next| !is_newline(next)) {
                    index += 1;
                }
            }
            '/' if at(index + 1) == Some('*') => index = skip_block_comment(&at, index),
            '/' if at(index + 1) == Some('-') => {
                index += 2;
                next = next.slashdashed();
            }
            '(' => {
                // A type annotation: skip to its `)`, past any string, raw string or comment inside it.
                index += 1;
                while let Some(inside) = at(index) {
                    if inside == ')' {
                        index += 1;
                        break;
                    }
                    index = match inside {
                        '"' => skip_string(&at, index),
                        '#' => skip_hash_token(&at, index),
                        '/' if at(index + 1) == Some('*') => skip_block_comment(&at, index),
                        '/' if at(index + 1) == Some('/') => {
                            while at(index).is_some_and(|after| !is_newline(after)) {
                                index += 1;
                            }
                            index
                        }
                        _ => index + 1,
                    };
                }
                next = next.settled();
            }
            '"' => {
                index = skip_string(&at, index);
                next = Next::Entry;
            }
            '#' => {
                index = skip_hash_token(&at, index);
                next = Next::Entry;
            }
            _ if ends_word(character) => index += 1,
            _ => {
                let start = index;
                while at(index).is_some_and(|next| !ends_word(next)) {
                    index += 1;
                }
                let word = &text[offset(start)..offset(index)];
                let is_flag = word == "true" || word == "false";
                let is_property_name = precedes_equals(&at, index);
                if is_flag && !next.is_name() && !is_property_name {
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
                next = Next::Entry;
            }
        }
    }
    out.push_str(&text[copied..]);
    Rewritten { text: out, edits }
}

/// Whether the next thing after `index`, past spaces, block comments and line continuations, is the `=` of a property.
fn precedes_equals(at: &impl Fn(usize) -> Option<char>, mut index: usize) -> bool {
    loop {
        match at(index) {
            Some('=') => return true,
            Some(character) if is_space(character) => index += 1,
            Some('/') if at(index + 1) == Some('*') => index = skip_block_comment(at, index),
            Some('\\') => match skip_continuation(at, index) {
                (after, true) => index = after,
                (_, false) => return false,
            },
            _ => return false,
        }
    }
}

/// The index after the line continuation whose `\` is at `index` (spaces and block comments, an optional line comment and
/// one newline), and whether a newline ended it, which makes it a continuation.
fn skip_continuation(at: &impl Fn(usize) -> Option<char>, mut index: usize) -> (usize, bool) {
    index += 1;
    loop {
        while at(index).is_some_and(is_space) {
            index += 1;
        }
        if at(index) == Some('/') && at(index + 1) == Some('*') {
            index = skip_block_comment(at, index);
        } else {
            break;
        }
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
        (index + 1, true)
    } else {
        (index, false)
    }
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

/// Whether the `"` at `index` opens a multi-line string: `"""` and then a newline at once, as KDL 2.0 has it. `"""` followed by
/// anything else is no multi-line string (`#"""x"#` is the raw string `""x`).
fn opens_multi_line(at: &impl Fn(usize) -> Option<char>, index: usize) -> bool {
    at(index + 1) == Some('"') && at(index + 2) == Some('"') && at(index + 3).is_some_and(is_newline)
}

/// The index after the `"…"` or `"""…"""` string that starts at `index`.
fn skip_string(at: &impl Fn(usize) -> Option<char>, mut index: usize) -> usize {
    let multi = opens_multi_line(at, index);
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
    let multi = opens_multi_line(at, index);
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
    fn a_slashdash_may_be_followed_by_a_newline_and_the_word_after_it_keeps_its_part() {
        // An entry of `a`, not the name of a node.
        assert_eq!(rewritten("a /-\n  true\nb\n"), "a /-\n  \"true\"\nb\n");
        assert_eq!(rewritten("a /- // why\n  false 1\n"), "a /- // why\n  \"false\" 1\n");
        // The name of a node, so it is left alone.
        assert_eq!(rewritten("/-\ntrue 1\nb true\n"), "/-\ntrue 1\nb \"true\"\n");
        assert_eq!(rewritten("/- \n\n true 1\n"), "/- \n\n true 1\n");
    }

    #[test]
    fn a_line_continuation_keeps_the_node_going() {
        assert_eq!(rewritten("a 1 \\\n  true\n"), "a 1 \\\n  \"true\"\n");
    }

    #[test]
    fn a_line_continuation_may_carry_block_comments() {
        assert_eq!(rewritten("a 1 \\ /* x */\n  true\n"), "a 1 \\ /* x */\n  \"true\"\n");
        assert_eq!(
            rewritten("a 1 \\ /* x */ /* /* y */ */ // z\n  false\n"),
            "a 1 \\ /* x */ /* /* y */ */ // z\n  \"false\"\n"
        );
    }

    #[test]
    fn a_word_before_an_equals_sign_past_a_continuation_with_block_comments_is_a_property_name() {
        for text in [
            "a true \\ /* c */\n = \"hello\"\n",
            "a true \\ /* c */ /* d */ // e\n = \"hello\"\n",
        ] {
            assert_eq!(rewritten(text), text, "{text:?}");
        }
    }

    #[test]
    fn three_quotes_with_no_newline_after_them_open_no_multi_line_string() {
        assert_eq!(
            rewritten("a #\"\"\"foo\"# true\nb false\n"),
            "a #\"\"\"foo\"# \"true\"\nb \"false\"\n"
        );
        assert_eq!(
            rewritten("a #\"\"\"\nx\"# true\n\"\"\"#\n"),
            "a #\"\"\"\nx\"# true\n\"\"\"#\n"
        );
    }

    #[test]
    fn a_type_annotation_may_hold_raw_strings_and_comments() {
        assert_eq!(rewritten("a (#\"x)\"#)true\n"), "a (#\"x)\"#)\"true\"\n");
        assert_eq!(rewritten("a (\"x)\")true\n"), "a (\"x)\")\"true\"\n");
        assert_eq!(rewritten("a (/* ) */x)true\n"), "a (/* ) */x)\"true\"\n");
        assert_eq!(
            rewritten("a (#\"\"\"x)\"\"\"#)false\n"),
            "a (#\"\"\"x)\"\"\"#)\"false\"\n"
        );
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
