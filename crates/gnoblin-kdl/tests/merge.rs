//! The merge rules, each by its syntax alone: blocks, keyed blocks, leaves, position, chords, spans.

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
            "input {\n    keyboard {\n        repeat-interval 33\n    }\n    touchpad {\n        tap true\n    }\n}\n",
        )],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "input {\n  keyboard {\n    delay 250\n    repeat-interval 33\n  }\n  touchpad {\n    tap \"true\"\n  }\n}\n"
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
fn a_leaf_with_properties_replaces_an_earlier_leaf_whole() {
    let (tree, errs, _) = merged("position x=0 y=0\nposition x=3\nsize w=1 h=2\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "position x=3\nsize w=1 h=2\n");
}

#[test]
fn reset_and_remove_are_ordinary_node_names_and_delete_nothing() {
    let (tree, errs, _) = merged("a 1\nb 2\nremove \"a\"\nreset \"b\"\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "a 1\nb 2\nremove \"a\"\nreset \"b\"\n");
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
fn a_key_written_twice_inside_one_new_block_is_one_node() {
    let (tree, errs, _) = merged(
        "w {\n    rule \"a\" {\n        x 1\n    }\n    rule \"a\" {\n        y 2\n    }\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "w {\n  rule \"a\" {\n    x 1\n    y 2\n  }\n}\n");
}

#[test]
fn a_property_on_a_block_is_refused_with_its_place_and_the_tree_is_empty() {
    let home = Home::new();
    home.write("config.kdl", "m {\n    x 1\n}\nn a=1 {\n    y 2\n}\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:4:3: properties are not allowed on a block; write them as children"]
    );
    assert!(loaded.nodes.is_empty());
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
