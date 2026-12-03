//! A bare `true` or `false` as a value (the one deviation from KDL 2.0): where it is read, where it is left alone, and that every
//! place a message names is a place in the file as written.

mod common;

use common::{Home, dump, errors};
use gnoblin_kdl::{Loaded, Scalar};

fn load(text: &str) -> (Home, Loaded) {
    let home = Home::new();
    home.write("config.kdl", text);
    let loaded = home.load();
    (home, loaded)
}

#[test]
fn a_bare_true_and_false_are_read_as_arguments_and_property_values() {
    // A block takes one argument at most, so the bare word after another argument is on a leaf, and a block's key is one too.
    let (_home, loaded) = load("a true\nb false\nc x=true y=false\nd 1 true\nf true {\n    e false\n}\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(
        dump(&loaded.nodes),
        "a \"true\"\nb \"false\"\nc x=\"true\" y=\"false\"\nd 1 \"true\"\nf \"true\" {\n  e \"false\"\n}\n"
    );
    assert_eq!(loaded.nodes[0].args[0].value, Scalar::Bare(true));
    assert_eq!(loaded.nodes[0].args[0].value.flag(), Ok(true));
    assert_eq!(loaded.nodes[1].args[0].value.flag(), Ok(false));
}

#[test]
fn hash_booleans_stay_booleans_and_both_spellings_are_flags() {
    let (_home, loaded) = load("a #true\nb #false\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(loaded.nodes[0].args[0].value, Scalar::Bool(true));
    assert_eq!(loaded.nodes[1].args[0].value.flag(), Ok(false));
}

#[test]
fn any_other_word_is_not_a_flag_and_the_message_says_what_is_accepted() {
    for (text, shown) in [
        ("\"yes\"", "\"yes\""),
        ("on", "\"on\""),
        ("1", "1"),
        ("#null", "`#null`"),
        ("\"True\"", "\"True\""),
    ] {
        let (_home, loaded) = load(&format!("a {text}\n"));
        assert_eq!(
            loaded.nodes[0].args[0].value.flag(),
            Err(format!("expected true or false, not {shown}"))
        );
    }
}

#[test]
fn text_that_looks_like_a_flag_inside_a_string_is_left_alone() {
    let (_home, loaded) = load(
        "a \"x true y\"\nb #\"x true \" false\"#\nc \"\"\"\n    true\n    false\n    \"\"\"\nd \"say \\\" true\"\n",
    );
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(loaded.nodes[0].args[0].value, Scalar::Str("x true y".to_owned()));
    assert_eq!(loaded.nodes[1].args[0].value, Scalar::Str("x true \" false".to_owned()));
    assert_eq!(loaded.nodes[2].args[0].value, Scalar::Str("true\nfalse".to_owned()));
    assert_eq!(loaded.nodes[3].args[0].value, Scalar::Str("say \" true".to_owned()));
}

#[test]
fn comments_are_left_alone_and_a_slashdashed_value_is_read_then_dropped_by_the_parser() {
    let (_home, loaded) = load(
        "a 1 // true\nb /* true */ 2 /* x /* false */ y */ 3\n/- c true\nd /- true false\ne /-x=true y=false\nf /- { g true }\nh true\n",
    );
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(
        dump(&loaded.nodes),
        "a 1\nb 2 3\nd \"false\"\ne y=\"false\"\nf\nh \"true\"\n"
    );
}

#[test]
fn a_node_name_and_a_property_name_are_never_rewritten() {
    // KDL 2.0 refuses a node called `true`; this crate does not change that.
    let (_home, loaded) = load("true 1\n");
    assert!(!errors(&loaded).is_empty(), "{:?}", errors(&loaded));
    let (_home, loaded) = load("a true=1\n");
    assert!(!errors(&loaded).is_empty(), "{:?}", errors(&loaded));
    let (_home, loaded) = load("a true-ish falsey\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a \"true-ish\" \"falsey\"\n");
}

#[test]
fn a_node_after_a_rewritten_value_keeps_its_line_and_column() {
    let (_home, loaded) = load("a true false x=true\n  b true y=false\nc  true 7\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let at = |index: usize| loaded.sources.locate(loaded.nodes[index].span);
    assert_eq!(at(0), "config.kdl:1:1");
    assert_eq!(at(1), "config.kdl:2:3");
    assert_eq!(at(2), "config.kdl:3:1");
    let node = &loaded.nodes[2];
    assert_eq!(loaded.sources.locate(node.args[0].span), "config.kdl:3:4");
    assert_eq!(loaded.sources.locate(node.args[1].span), "config.kdl:3:9");
    let first = &loaded.nodes[0];
    assert_eq!(loaded.sources.locate(first.args[1].span), "config.kdl:1:8");
    assert_eq!(loaded.sources.locate(first.props[0].span), "config.kdl:1:14");
    // The spans cover the words as written, not as quoted.
    assert_eq!(first.args[0].span.len, 4);
    assert_eq!(first.args[1].span.len, 5);
    assert_eq!(first.props[0].span.len, 6);
}

#[test]
fn a_syntax_error_after_a_rewritten_value_points_at_the_file_as_written() {
    let (_home, loaded) = load("a true false\nb true )\n");
    let found = errors(&loaded);
    assert!(!found.is_empty(), "{found:?}");
    assert!(found.iter().all(|line| line.starts_with("config.kdl:2:")), "{found:?}");
}

#[test]
fn an_error_on_the_line_after_a_rewritten_value_has_the_right_column() {
    let home = Home::new();
    home.write("config.kdl", "a true true true\ninclude 3\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:2:9: `include` takes a path as a string, not an integer"]
    );
    home.write(
        "config.kdl",
        "a true true true\nb { c true }\ninclude \"x.kdl\" optional=\"yes\"\n",
    );
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:3:17: `optional`: expected true or false, not \"yes\""]
    );
}

#[test]
fn a_value_after_a_type_annotation_and_over_a_continued_line_is_rewritten() {
    let (_home, loaded) = load("a (flag)true \\\n  false\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a \"true\" \"false\"\n");
    assert_eq!(loaded.sources.locate(loaded.nodes[0].args[1].span), "config.kdl:2:3");
}

#[test]
fn only_a_bare_word_casts_to_a_boolean_and_a_quoted_one_is_a_string_that_does_not() {
    let (_home, loaded) = load("a true \"true\" #true x=false y=\"false\" z=\"yes\"\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let node = &loaded.nodes[0];
    assert_eq!(node.args[0].value, Scalar::Bare(true));
    assert_eq!(node.args[1].value, Scalar::Str("true".to_owned()));
    assert_eq!(node.args[2].value, Scalar::Bool(true));
    assert_eq!(node.prop("x").expect("x").value, Scalar::Bare(false));
    assert_eq!(node.prop("y").expect("y").value, Scalar::Str("false".to_owned()));
    assert_eq!(node.args[0].value.flag(), Ok(true));
    assert_eq!(node.args[2].value.flag(), Ok(true));
    assert_eq!(node.prop("x").expect("x").value.flag(), Ok(false));
    assert_eq!(
        node.args[1].value.flag(),
        Err("expected true or false; \"true\" in quotes is a string, write true".to_owned())
    );
    assert_eq!(
        node.prop("z").expect("z").value.flag(),
        Err("expected true or false, not \"yes\"".to_owned())
    );
}

#[test]
fn a_slashdash_followed_by_a_newline_still_has_its_value_read_as_a_value() {
    let (_home, loaded) = load("a /-\n  true\nb 1\n/-\nt 2\nc true\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a\nb 1\nc \"true\"\n");
}

#[test]
fn a_line_continuation_may_carry_a_block_comment() {
    let (_home, loaded) = load("a 1 \\ /* why */\n  true\nb false\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1 \"true\"\nb \"false\"\n");
    assert_eq!(loaded.sources.locate(loaded.nodes[0].args[1].span), "config.kdl:2:3");
}

#[test]
fn a_type_annotation_may_be_a_raw_string_with_a_parenthesis_in_it() {
    let (_home, loaded) = load("a (#\"x)\"#)true\nb false\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a \"true\"\nb \"false\"\n");
    assert_eq!(loaded.nodes[0].args[0].ty.as_deref(), Some("x)"));
}

#[test]
fn a_property_name_with_spaces_before_the_equals_sign_is_not_a_value() {
    // `true = "hello"` is a property called `true`, which KDL 2.0 refuses as it refuses `true=1`; the value stays what it was.
    for text in [
        "a true = \"hello\"\n",
        "a true= \"hello\"\n",
        "a true /* why */ = \"hello\"\n",
        "a true \\\n  = \"hello\"\n",
        "a true \\ /* c */\n  = \"hello\"\n",
        "a true \\ /* c */ /* d */ // e\n  = \"hello\"\n",
    ] {
        let (_home, loaded) = load(text);
        assert!(!errors(&loaded).is_empty(), "{text:?}: {:?}", errors(&loaded));
    }
    let (_home, loaded) = load("a x = \"true\" y = true z = false w = \"hello\"\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let node = &loaded.nodes[0];
    assert_eq!(node.prop("x").expect("x").value, Scalar::Str("true".to_owned()));
    assert_eq!(node.prop("y").expect("y").value, Scalar::Bare(true));
    assert_eq!(node.prop("z").expect("z").value, Scalar::Bare(false));
    assert_eq!(node.prop("w").expect("w").value, Scalar::Str("hello".to_owned()));
}

#[test]
fn a_raw_string_that_starts_with_two_quotes_on_one_line_ends_where_it_ends() {
    // `#"""foo"#` is the raw string `""foo`: no newline follows the three quotes, so it is no multi-line string, and the bare
    // words after it are values.
    let (_home, loaded) = load("a #\"\"\"foo\"# true\nb false\n");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(loaded.nodes[0].args[0].value, Scalar::Str("\"\"foo".to_owned()));
    assert_eq!(loaded.nodes[0].args[1].value, Scalar::Bare(true));
    assert_eq!(loaded.nodes[1].args[0].value, Scalar::Bare(false));
}
