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

/// `merged` with the top-level names `core` as core sections, whose leaves follow the core rules: a plugin section's own rules
/// (module docs of the merge, "Plugin sections") list the leaves one stretch writes.
fn merged_in_core(main: &str, core: &'static [&'static str]) -> (String, Vec<String>) {
    let home = Home::new();
    home.write("config.kdl", main);
    let loaded = gnoblin_kdl::load(
        &home.path("config.kdl"),
        &gnoblin_kdl::Options {
            core,
            ..gnoblin_kdl::Options::default()
        },
    );
    (dump(&loaded.nodes), errors(&loaded))
}

#[test]
fn blocks_merge_child_by_child_and_a_later_leaf_replaces_an_earlier_one_whole() {
    let (tree, errs) = merged_in_core(
        "master {\n    ratio 0.5\n    count 1\n    buttons \"close\" \"minimise\"\n}\nmaster {\n    ratio 0.6\n    buttons \"close\"\n}\n",
        &["master"],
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
    let (tree, errs) = merged_in_core(
        "output \"DP-2\" {\n    scale 1\n    mode \"1920x1080\"\n}\noutput \"eDP-1\" {\n    scale 1.5\n}\noutput \"DP-2\" {\n    scale 2\n}\n",
        &["output"],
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
    // One node, which takes the name and key of the node that wrote it last.
    assert_eq!(tree, "workspace \"1\" {\n  name \"a\"\n  layout \"b\"\n}\n");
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
fn in_a_plugin_section_a_leaf_with_a_key_and_properties_is_an_entry_known_by_its_key() {
    let (tree, errs, _) = merged(
        "gestures {\n    gesture \"four-up\" {\n        fingers 4\n    }\n    gesture \"mute\" gesture=\"pinch\" fingers=3\n    gesture \"again\" gesture=\"pinch\" fingers=3\n    gesture \"mute\" fingers=5\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "gestures {\n  gesture \"four-up\" {\n    fingers 4\n  }\n  gesture \"mute\" fingers=5\n  gesture \"again\" gesture=\"pinch\" fingers=3\n}\n"
    );
}

#[test]
fn in_a_plugin_section_leaves_of_one_name_in_one_stretch_are_a_list_in_written_order() {
    // Bare entries, a setting written twice and an entry written twice are all kept: the plugin's reader decides which are a
    // list and which a mistake. A number or a boolean is no key, with properties or without.
    let (tree, errs, _) = merged(
        "switcher {\n    workspace \"a\"\n    workspace \"b\"\n    radius 5\n    radius 10\n    workspace \"a\"\n    tint 1 a=1\n    tint 1 a=2\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "switcher {\n  workspace \"a\"\n  workspace \"b\"\n  radius 5\n  radius 10\n  workspace \"a\"\n  tint 1 a=1\n  tint 1 a=2\n}\n"
    );
}

#[test]
fn in_a_plugin_section_a_later_file_overrides_a_setting_a_drop_in_wrote() {
    let (tree, errs, _) = merged(
        "include \"drop.kdl\"\nblur {\n    radius 10\n}\n",
        &[("drop.kdl", "blur {\n    radius 5\n    passes 2\n}\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "blur {\n  radius 10\n  passes 2\n}\n");
    // Written again after another include, a value is the last one written, wherever the earlier ones stood.
    let (tree, errs, _) = merged(
        "blur {\n    radius 1\n}\ninclude \"b.kdl\"\nblur {\n    radius 3\n}\n",
        &[("b.kdl", "blur {\n    radius 2\n}\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "blur {\n  radius 3\n}\n");
}

#[test]
fn in_a_plugin_section_a_later_stretch_replaces_a_bare_list_whole() {
    let (tree, errs, _) = merged(
        "switcher {\n    workspace \"x\"\n}\ninclude \"drop.kdl\"\nswitcher {\n    workspace \"c\"\n    workspace \"d\"\n}\n",
        &[(
            "drop.kdl",
            "switcher {\n    workspace \"a\"\n    workspace \"b\"\n    gap 4\n}\n",
        )],
    );
    assert_eq!(errs, Vec::<String>::new());
    // The drop-in's list replaced `x`; the lines after the include replaced the drop-in's, and its other setting stays.
    assert_eq!(tree, "switcher {\n  workspace \"c\"\n  gap 4\n  workspace \"d\"\n}\n");
}

#[test]
fn in_a_plugin_section_keyed_blocks_and_keyed_entries_still_merge_by_key_across_files() {
    let (tree, errs, _) = merged(
        "include \"drop.kdl\"\nrules {\n    rule \"web\" {\n        b 2\n    }\n    rule \"mail\" {\n        c 3\n    }\n    gesture \"mute\" fingers=5\n}\n",
        &[(
            "drop.kdl",
            "rules {\n    rule \"web\" {\n        a 1\n    }\n    gesture \"mute\" fingers=3\n    gesture \"again\" fingers=4\n}\n",
        )],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "rules {\n  rule \"web\" {\n    a 1\n    b 2\n  }\n  gesture \"mute\" fingers=5\n  gesture \"again\" fingers=4\n  rule \"mail\" {\n    c 3\n  }\n}\n"
    );
}

#[test]
fn in_a_plugin_section_the_hosts_keys_are_one_setting_each() {
    let (tree, errs, _) = merged(
        "x {\n    enabled true\n    path \"/a.so\"\n    enabled false\n    path \"/b.so\"\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "x {\n  enabled \"false\"\n  path \"/b.so\"\n}\n");
    // Below the section's own keys the names are the plugin's, and listed like any other.
    let (tree, _, _) = merged(
        "x {\n    y {\n        path \"/a\"\n        path \"/b\"\n    }\n}\n",
        &[],
    );
    assert_eq!(tree, "x {\n  y {\n    path \"/a\"\n    path \"/b\"\n  }\n}\n");
}

#[test]
fn in_a_plugin_section_a_leaf_and_a_block_with_no_key_replace_each_other_whole() {
    let (tree, errs, _) = merged("p {\n    tint {\n        red 1\n    }\n    tint red=0.5\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "p {\n  tint red=0.5\n}\n");
    let (tree, errs, _) = merged(
        "p {\n    mode \"a\"\n    other 1\n    mode \"b\"\n    mode {\n        x 1\n    }\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "p {\n  mode {\n    x 1\n  }\n  other 1\n}\n");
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

/// `output` is a table of entries at the top level; `inherit` stands for its entries.
fn outputs(path: &[String], name: &str) -> Option<gnoblin_kdl::Collection> {
    (path.is_empty() && name == "output").then(|| gnoblin_kdl::Collection {
        field: "output".to_owned(),
        singular: "output".to_owned(),
        keyed_by_name: true,
        inherit: true,
    })
}

fn with_outputs(main: &str, files: &[(&str, &str)]) -> (String, Vec<String>) {
    let home = Home::new();
    home.write("config.kdl", main);
    for (name, text) in files {
        home.write(name, text);
    }
    let loaded = gnoblin_kdl::load(
        &home.path("config.kdl"),
        &gnoblin_kdl::Options {
            collections: outputs,
            ..gnoblin_kdl::Options::default()
        },
    );
    (dump(&loaded.nodes), errors(&loaded))
}

#[test]
fn an_entry_of_a_collection_is_one_node_whichever_form_wrote_it_and_the_last_write_wins() {
    let (tree, errs) = with_outputs(
        "output \"A\" {\n    x 1\n}\ninclude \"b.kdl\"\noutput \"A\" {\n    y 3\n}\n",
        &[("b.kdl", "output {\n    A {\n        x 2\n        y 2\n    }\n}\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "output {\n  output \"A\" {\n    x 2\n    y 3\n  }\n}\n");
    let (tree, _) = with_outputs("output \"A\" {\n    x 1\n}\noutput \"inherit\"\n", &[]);
    assert_eq!(tree, "output \"inherit\"\n", "the word replaces the entries");
}

#[test]
fn an_entry_written_twice_in_one_stretch_of_a_file_is_an_error_and_after_an_include_line_is_not() {
    let (_, errs) = with_outputs(
        "output \"A\" {\n    x 1\n}\noutput {\n    A {\n        x 2\n    }\n}\n",
        &[],
    );
    assert_eq!(errs, vec!["config.kdl:5:5: `A` is written twice in `output`"]);
    // An include that writes nothing still separates the two.
    let (tree, errs) = with_outputs(
        "output \"A\" {\n    x 1\n}\ninclude \"empty.d/*.kdl\"\noutput \"A\" {\n    x 2\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "output {\n  output \"A\" {\n    x 2\n  }\n}\n");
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
fn a_block_takes_one_argument_at_most_its_key() {
    let home = Home::new();
    home.write("config.kdl", "m \"a\" {\n    x 1\n}\nn \"b\" \"extra\" {\n    y 2\n}\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:4:7: a block takes one argument at most, its key; write the rest as children"]
    );
    assert!(loaded.nodes.is_empty());
}

#[test]
fn an_argument_after_the_key_never_becomes_the_key_of_an_entry_written_in_the_other_form() {
    let block = "output {\n    DP-1 {\n        x 3\n    }\n}\n";
    let keyed = "output \"DP-1\" \"extra\" {\n    x 2\n}\n";
    for (first, second, place) in [(block, keyed, "b.kdl:1:15"), (keyed, block, "config.kdl:1:15")] {
        let (tree, errs) = with_outputs(&format!("{first}include \"b.kdl\"\n"), &[("b.kdl", second)]);
        assert_eq!(
            errs,
            vec![format!(
                "{place}: a block takes one argument at most, its key; write the rest as children"
            )]
        );
        assert_eq!(tree, "", "no entry keyed \"extra\"");
    }
}

#[test]
fn a_table_entry_named_in_its_block_takes_no_second_key_and_merges_with_nothing() {
    let named = "output {\n    DP-1 \"DP-2\" {\n        x 2\n    }\n}\n";
    let keyed = "output \"DP-2\" {\n}\n";
    for (first, second, place) in [(named, keyed, "config.kdl:2:10"), (keyed, named, "b.kdl:2:10")] {
        let (tree, errs) = with_outputs(&format!("{first}include \"b.kdl\"\n"), &[("b.kdl", second)]);
        assert_eq!(
            errs,
            vec![format!(
                "{place}: `DP-1` and \"DP-2\" both name this entry of `output`; write one"
            )],
            "{first}{second}"
        );
        assert_eq!(tree, "", "DP-2 takes nothing the entry with two keys wrote");
    }
    // The collection's own name has its key as the argument.
    let (tree, errs) = with_outputs("output {\n    output \"DP-2\" {\n        x 1\n    }\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "output {\n  output \"DP-2\" {\n    x 1\n  }\n}\n");
}

#[test]
fn a_collection_takes_no_properties_and_a_leaf_with_them_is_no_empty_collection() {
    let (tree, errs) = with_outputs("output {\n    A {\n        x 1\n    }\n}\noutput x=1\n", &[]);
    assert_eq!(
        errs,
        vec!["config.kdl:6:8: properties are not allowed on `output`: its entries go in a block, as in `output { … }`"]
    );
    assert_eq!(tree, "");
    // With no property, the leaf is the collection with no entries, as an empty block is.
    let (tree, errs) = with_outputs("output {\n    A {\n        x 1\n    }\n}\noutput\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "output {\n  A {\n    x 1\n  }\n}\n");
}

#[test]
fn the_key_of_an_entry_is_a_string_or_a_whole_number() {
    for (main, place, kind) in [
        ("output false\n", "config.kdl:1:8", "a boolean"),
        (
            "output {\n    A {\n        x 1\n    }\n}\noutput true\n",
            "config.kdl:6:8",
            "a boolean",
        ),
        ("output {\n    A #null\n}\n", "config.kdl:2:7", "`#null`"),
        ("output 1.5 {\n}\n", "config.kdl:1:8", "a number with a fraction"),
    ] {
        let (tree, errs) = with_outputs(main, &[]);
        assert_eq!(
            errs,
            vec![format!(
                "{place}: the key of an entry of `output` is a string or a whole number, not {kind}"
            )],
            "{main}"
        );
        assert_eq!(tree, "");
    }
    let (tree, errs) = with_outputs(
        "output 1 {\n    x 1\n}\noutput {\n    \"1\" {\n        y 2\n    }\n}\n",
        &[],
    );
    assert_eq!(errs, vec!["config.kdl:5:5: `1` is written twice in `output`"]);
    assert_eq!(tree, "");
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
    // A merged block has the place of the block that wrote it last; each child keeps its own.
    assert_eq!(loaded.sources.locate(decorations.span), "colours.kdl:2:1");
    let fill = decorations.child("focused-fill").expect("a child");
    assert_eq!(loaded.sources.locate(fill.span), "colours.kdl:3:5");
    let height = decorations.child("height").expect("a child");
    assert_eq!(loaded.sources.locate(height.span), "config.kdl:2:5");
    assert_eq!(loaded.sources.locate(fill.args[0].span), "colours.kdl:3:18");
}

#[test]
fn a_section_shorthand_after_its_block_sets_enabled_and_keeps_the_rest_of_the_block() {
    let (tree, errs, _) = merged(
        "firefox-rules {\n    path \"/a.so\"\n    depth 3\n}\ninclude \"off.kdl\"\n",
        &[("off.kdl", "firefox-rules false\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        tree,
        "firefox-rules {\n  path \"/a.so\"\n  depth 3\n  enabled \"false\"\n}\n"
    );
}

#[test]
fn a_section_block_after_its_shorthand_has_the_shorthands_enabled_and_may_override_it() {
    let (tree, errs, _) = merged("overview false\noverview {\n    depth 3\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "overview {\n  enabled \"false\"\n  depth 3\n}\n");
    let (tree, errs, _) = merged("overview false\noverview {\n    enabled true\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "overview {\n  enabled \"true\"\n}\n");
}

#[test]
fn two_shorthands_are_two_leaves_and_the_later_replaces_the_earlier() {
    let (tree, errs, _) = merged("overview false\noverview true\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "overview \"true\"\n");
}

#[test]
fn the_shorthand_rule_is_for_the_top_level_only() {
    let (tree, errs, _) = merged("a {\n    b {\n        c 1\n    }\n}\na {\n    b true\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "a {\n  b \"true\"\n}\n");
}

#[test]
fn a_core_section_has_no_shorthand_so_its_leaf_and_block_replace_each_other_like_any_other() {
    let with_core = |main: &str| {
        let home = Home::new();
        home.write("config.kdl", main);
        let loaded = gnoblin_kdl::load(
            &home.path("config.kdl"),
            &gnoblin_kdl::Options {
                core: &["keyring"],
                ..gnoblin_kdl::Options::default()
            },
        );
        (dump(&loaded.nodes), errors(&loaded))
    };
    let (tree, errs) = with_core("keyring {\n    x 1\n}\nkeyring false\n");
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "keyring \"false\"\n");
    let (tree, errs) = with_core("keyring false\nkeyring {\n    x 1\n}\n");
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(tree, "keyring {\n  x 1\n}\n");
    // A name the caller does not call core is a plugin section's, and keeps the shorthand.
    let (tree, _) = with_core("overview false\noverview {\n    depth 3\n}\n");
    assert_eq!(tree, "overview {\n  enabled \"false\"\n  depth 3\n}\n");
}
