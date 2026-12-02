//! The merge rules, each by its syntax alone: blocks, keyed blocks, leaves, `reset`, `remove`, position, chords, spans.

mod common;

use common::{Home, dump, errors, warnings};

fn merged(main: &str, files: &[(&str, &str)]) -> (String, Vec<String>, Vec<String>) {
    let home = Home::new();
    home.write("config.kdl", main);
    for (name, text) in files {
        home.write(name, text);
    }
    let loaded = home.load();
    (dump(&loaded.nodes), errors(&loaded), warnings(&loaded))
}

#[test]
fn blocks_merge_child_by_child_and_a_later_leaf_replaces_an_earlier_one_whole() {
    let (tree, errs, _) = merged(
        "master {\n    ratio 0.5\n    count 1\n    buttons \"close\" \"minimise\"\n}\nmaster {\n    ratio 0.6\n    buttons \"close\"\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "master {\n  ratio 0.6\n  count 1\n  buttons \"close\"\n}\n");
}

#[test]
fn blocks_merge_through_several_levels() {
    let (tree, errs, _) = merged(
        "input {\n    keyboard {\n        delay 250\n    }\n}\ninclude \"more.kdl\"\n",
        &[(
            "more.kdl",
            "input {\n    keyboard {\n        repeat-interval 33\n    }\n    touchpad {\n        tap #true\n    }\n}\n",
        )],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "input {\n  keyboard {\n    delay 250\n    repeat-interval 33\n  }\n  touchpad {\n    tap #true\n  }\n}\n"
    );
}

#[test]
fn keyed_blocks_merge_by_name_and_key_and_other_keys_stay_apart() {
    let (tree, errs, _) = merged(
        "output \"DP-2\" {\n    scale 1\n    mode \"1920x1080\"\n}\noutput \"eDP-1\" {\n    scale 1.5\n}\noutput \"DP-2\" {\n    scale 2\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "output \"DP-2\" {\n  scale 2\n  mode \"1920x1080\"\n}\noutput \"eDP-1\" {\n  scale 1.5\n}\n"
    );
}

#[test]
fn a_key_is_its_text_so_a_number_and_a_string_are_one_key() {
    let (tree, _, _) = merged(
        "workspace 1 {\n    name \"a\"\n}\nworkspace \"1\" {\n    layout \"b\"\n}\n",
        &[],
    );
    assert_eq!(tree, "workspace 1 {\n  name \"a\"\n  layout \"b\"\n}\n");
}

#[test]
fn blocks_without_a_key_merge_into_one_so_repeated_things_need_keys() {
    let (tree, _, _) = merged("rule {\n    a 1\n}\nrule {\n    b 2\n}\n", &[]);
    assert_eq!(tree, "rule {\n  a 1\n  b 2\n}\n");
}

#[test]
fn a_merged_node_keeps_the_position_where_it_first_appeared() {
    let (tree, _, _) = merged("a 1\nb {\n    x 1\n}\nc 3\nb {\n    y 2\n}\na 9\n", &[]);
    assert_eq!(tree, "a 9\nb {\n  x 1\n  y 2\n}\nc 3\n");
}

#[test]
fn reset_drops_what_an_earlier_block_held_and_keeps_its_position() {
    let (tree, errs, _) = merged(
        "a 1\nmaster {\n    ratio 0.5\n    count 3\n}\nb 2\nmaster reset=#true {\n    ratio 0.7\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "a 1\nmaster {\n  ratio 0.7\n}\nb 2\n");
}

#[test]
fn reset_on_a_keyed_block_resets_only_that_key() {
    let (tree, _, _) = merged(
        "output \"A\" {\n    scale 1\n    mode \"x\"\n}\noutput \"B\" {\n    scale 2\n}\noutput \"A\" reset=#true {\n    scale 3\n}\n",
        &[],
    );
    assert_eq!(tree, "output \"A\" {\n  scale 3\n}\noutput \"B\" {\n  scale 2\n}\n");
}

#[test]
fn reset_with_nothing_earlier_is_the_block_itself() {
    let (tree, errs, _) = merged("master reset=#true {\n    ratio 0.7\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "master {\n  ratio 0.7\n}\n");
}

#[test]
fn reset_false_is_read_and_dropped() {
    let (tree, errs, _) = merged("m {\n    a 1\n}\nm reset=#false {\n    b 2\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "m {\n  a 1\n  b 2\n}\n");
}

#[test]
fn reset_on_a_leaf_is_an_error() {
    let (_, errs, _) = merged("ratio 0.5\nratio 0.6 reset=#true\n", &[]);
    assert_eq!(
        errs,
        vec!["config.kdl:2:1: `reset=#true` applies to a block, and `ratio` has none"]
    );
}

#[test]
fn reset_and_remove_must_be_booleans() {
    let (_, errs, _) = merged("m reset=\"yes\" {\n}\nn remove=1\n", &[]);
    assert_eq!(
        errs,
        vec![
            "config.kdl:1:3: `reset` must be #true or #false, not a string",
            "config.kdl:3:3: `remove` must be #true or #false, not an integer",
        ]
    );
}

#[test]
fn remove_deletes_the_earlier_node_of_that_name() {
    let (tree, errs, _) = merged("a 1\nb 2\na remove=#true\nc 3\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "b 2\nc 3\n");
}

#[test]
fn remove_of_a_keyed_block_deletes_that_key_only() {
    let (tree, errs, _) = merged(
        "rule \"web\" {\n    a 1\n}\nrule \"mixer\" {\n    b 2\n}\nrule \"web\" remove=#true\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "rule \"mixer\" {\n  b 2\n}\n");
}

#[test]
fn a_node_after_a_remove_comes_back_at_the_end() {
    let (tree, _, _) = merged("a 1\nb 2\na remove=#true\na 3\n", &[]);
    assert_eq!(tree, "b 2\na 3\n");
}

#[test]
fn remove_of_a_node_that_is_not_there_does_nothing() {
    let (tree, errs, warns) = merged("a 1\nghost remove=#true\nrule \"nope\" remove=#true\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(warns, Vec::<String>::new());
    assert_eq!(tree, "a 1\n");
}

#[test]
fn remove_false_keeps_the_node_as_an_ordinary_one() {
    let (tree, _, _) = merged("a 1\na 2 remove=#false\n", &[]);
    assert_eq!(tree, "a 2\n");
}

#[test]
fn remove_works_at_any_depth() {
    let (tree, _, _) = merged(
        "d {\n    buttons \"x\"\n    height 3\n}\nd {\n    buttons remove=#true\n}\n",
        &[],
    );
    assert_eq!(tree, "d {\n  height 3\n}\n");
}

#[test]
fn remove_that_says_more_than_a_name_and_a_key_is_an_error() {
    for text in [
        "a 1\na remove=#true other=1\n",
        "a 1\na remove=#true {\n    x 1\n}\n",
        "a 1\na \"x\" \"y\" remove=#true\n",
        "a 1\na 5 6 remove=#true\n",
    ] {
        let (_, errs, _) = merged(text, &[]);
        assert!(
            errs.iter()
                .any(|line| line.contains("`remove=#true` takes nothing else")),
            "{text:?} gave {errs:?}"
        );
    }
}

#[test]
fn a_leaf_over_a_block_and_a_block_over_a_leaf_replace_the_earlier_node_whole() {
    let (tree, errs, _) = merged("a {\n    x 1\n}\na 5\nb 1\nb {\n    y 2\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "a 5\nb {\n  y 2\n}\n");
}

#[test]
fn a_keyed_block_and_an_unkeyed_block_of_one_name_are_two_nodes() {
    let (tree, _, _) = merged("rule {\n    a 1\n}\nrule \"web\" {\n    b 2\n}\n", &[]);
    assert_eq!(tree, "rule {\n  a 1\n}\nrule \"web\" {\n  b 2\n}\n");
}

#[test]
fn a_key_written_twice_inside_one_new_block_is_one_node_and_control_properties_are_read() {
    let (tree, errs, _) = merged(
        "w {\n    rule \"a\" {\n        x 1\n    }\n    rule \"a\" {\n        y 2\n    }\n    gone 1\n    gone remove=#true\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "w {\n  rule \"a\" {\n    x 1\n    y 2\n  }\n}\n");
}

#[test]
fn properties_on_a_block_merge_by_name_and_the_later_wins() {
    let (tree, _, _) = merged("m a=1 b=2 {\n    x 1\n}\nm b=3 {\n    y 2\n}\n", &[]);
    assert_eq!(tree, "m a=1 b=3 {\n  x 1\n  y 2\n}\n");
}

#[test]
fn chords_in_names_are_one_key_however_they_are_written() {
    let (tree, errs, _) = merged(
        "binds {\n    Super+Shift+1 {\n        a 1\n    }\n}\ninclude \"b.kdl\"\n",
        &[("b.kdl", "binds {\n    Shift+Super+1 {\n        b 2\n    }\n}\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "binds {\n  Shift+Super+1 {\n    a 1\n    b 2\n  }\n}\n");
}

#[test]
fn a_chord_as_a_key_argument_is_canonical_too() {
    let (tree, _, _) = merged(
        "bind \"Super+Shift+q\" {\n    a 1\n}\nbind \"Shift+Super+q\" {\n    b 2\n}\n",
        &[],
    );
    assert_eq!(tree, "bind \"Shift+Super+q\" {\n  a 1\n  b 2\n}\n");
}

#[test]
fn a_chord_in_a_leafs_arguments_is_left_alone() {
    let (tree, _, _) = merged("spawn \"ctrl+alt+t\"\nnote \"Super+x\"\n", &[]);
    assert_eq!(tree, "spawn \"ctrl+alt+t\"\nnote \"Super+x\"\n");
}

#[test]
fn a_key_with_no_modifier_is_a_chord_only_with_the_annotation() {
    let (tree, errs, _) = merged(
        "binds {\n    Print {\n        a 1\n    }\n    (chord)\"Print\" {\n        b 2\n    }\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    // `Print` without the annotation is a node named Print; with it, a chord that is the same text, so they merge.
    assert_eq!(tree, "binds {\n  Print {\n    a 1\n    b 2\n  }\n}\n");
}

#[test]
fn an_annotated_chord_is_taken_by_its_text_and_a_bad_one_is_an_error_with_its_place() {
    let (_, errs, _) = merged("binds {\n    (chord)\"Super+Super+q\" {\n    }\n}\n", &[]);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].starts_with("config.kdl:2:5: "), "{errs:?}");
    assert!(errs[0].contains("Super+Super+q"), "{errs:?}");
}

#[test]
fn a_modifier_the_matcher_refuses_is_refused_here_with_its_reason() {
    let (_, errs, _) = merged("binds {\n    Mod4+q {\n    }\n}\n", &[]);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].starts_with("config.kdl:2:5: "), "{errs:?}");
    assert!(errs[0].contains("Mod4"), "{errs:?}");
}

#[test]
fn a_node_keeps_the_place_it_was_written_through_the_merge() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "decorations {\n    height 30\n}\ninclude \"colours.kdl\"\n",
    );
    home.write(
        "colours.kdl",
        "// colours\ndecorations {\n    focused-fill \"#2e3440\"\n}\n",
    );
    let loaded = home.load();
    let decorations = &loaded.nodes[0];
    assert_eq!(loaded.sources.locate(decorations.span), "config.kdl:1:1");
    let fill = decorations.child("focused-fill").expect("a child");
    assert_eq!(loaded.sources.locate(fill.span), "colours.kdl:3:5");
    let height = decorations.child("height").expect("a child");
    assert_eq!(loaded.sources.locate(height.span), "config.kdl:2:5");
    assert_eq!(loaded.sources.locate(fill.args[0].span), "colours.kdl:3:18");
}
