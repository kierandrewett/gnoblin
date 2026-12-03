//! Plugin sections: every top-level block that is not a core section, its reserved keys, the leaf shorthand, and the rule for
//! whether a plugin is on.

mod common;

use common::{Home, errors};
use gnoblin_kdl::{PluginSection, is_enabled, read_sections};

/// The core sections this fixture knows. The crate itself knows none.
const CORE: &[&str] = &["input", "output", "window-management"];

/// What the sections of `main` (and the files it includes) read as, and the errors that reading found, rendered.
fn sections_of(main: &str, files: &[(&str, &str)]) -> (Vec<PluginSection>, Vec<String>) {
    let home = Home::new();
    home.write("config.kdl", main);
    for (name, text) in files {
        home.write(name, text);
    }
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new(), "the files load");
    let mut found = Vec::new();
    let sections = read_sections(&loaded.nodes, CORE, &mut found);
    let rendered = found.iter().map(|found| found.render(&loaded.sources)).collect();
    (sections, rendered)
}

fn names(sections: &[PluginSection]) -> Vec<&str> {
    sections.iter().map(|section| section.name.as_str()).collect()
}

#[test]
fn every_block_that_is_not_a_core_section_is_a_plugin_section_in_the_order_written() {
    let (sections, errs) = sections_of(
        "dwindle {\n    ratio 0.6\n}\ninput {\n    keyboard {\n        delay 250\n    }\n}\nfirefox-rules {\n    watch true\n}\noutput \"DP-2\" {\n    scale 1\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(names(&sections), vec!["dwindle", "firefox-rules"]);
}

#[test]
fn the_five_reserved_keys_are_the_hosts_and_every_other_key_is_the_plugins() {
    let (sections, errs) = sections_of(
        "my-tiler {\n    enabled true\n    path \"~/dev/my-tiler/libmy_tiler.so\"\n    command \"uv run tiler.py\"\n    isolate true\n    watch false\n    ratio 0.6\n    gap 4\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    let section = &sections[0];
    assert_eq!(section.enabled, Some(true));
    assert_eq!(section.path.as_deref(), Some("~/dev/my-tiler/libmy_tiler.so"));
    assert_eq!(section.command.as_deref(), Some("uv run tiler.py"));
    assert_eq!(section.isolate, Some(true));
    assert_eq!(section.watch, Some(false));
}

#[test]
fn a_section_that_sets_no_reserved_key_sets_none_of_them() {
    let (sections, errs) = sections_of("dwindle {\n    ratio 0.6\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(sections[0].enabled, None);
    assert_eq!(sections[0].path, None);
    assert_eq!(sections[0].command, None);
    assert_eq!(sections[0].isolate, None);
    assert_eq!(sections[0].watch, None);
}

#[test]
fn a_leaf_with_one_boolean_is_the_enabled_shorthand() {
    let (sections, errs) = sections_of("overview false\nfirefox-rules true\nclock #false\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(names(&sections), vec!["overview", "firefox-rules", "clock"]);
    assert_eq!(sections[0].enabled, Some(false));
    assert_eq!(sections[1].enabled, Some(true));
    assert_eq!(sections[2].enabled, Some(false));
}

#[test]
fn bare_and_hash_booleans_are_both_booleans_in_every_reserved_flag() {
    let (sections, errs) = sections_of(
        "a {\n    enabled true\n    isolate #true\n    watch false\n}\nb {\n    enabled #false\n    isolate false\n    watch #true\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(
        (sections[0].enabled, sections[0].isolate, sections[0].watch),
        (Some(true), Some(true), Some(false))
    );
    assert_eq!(
        (sections[1].enabled, sections[1].isolate, sections[1].watch),
        (Some(false), Some(false), Some(true))
    );
}

#[test]
fn a_word_that_is_not_true_or_false_is_refused_with_its_place_and_what_is_accepted() {
    let (sections, errs) = sections_of("p {\n    enabled \"yes\"\n    watch 1\n    isolate on\n}\nq on\n", &[]);
    assert_eq!(
        errs,
        vec![
            "config.kdl:2:13: expected true or false, not \"yes\"",
            "config.kdl:3:11: expected true or false, not 1",
            "config.kdl:4:13: expected true or false, not \"on\"",
            "config.kdl:6:3: expected true or false, not \"on\"",
        ]
    );
    assert!(sections.is_empty(), "a section with a problem is left out");
}

#[test]
fn a_reserved_key_takes_one_value_and_nothing_else() {
    let (_, errs) = sections_of(
        "p {\n    enabled\n    path \"a\" \"b\"\n    watch true extra=1\n    command {\n        x 1\n    }\n}\n",
        &[],
    );
    assert_eq!(errs.len(), 4, "{errs:?}");
    assert!(
        errs[0].starts_with("config.kdl:2:5: `enabled` takes one value and nothing else"),
        "{errs:?}"
    );
    assert!(
        errs[1].starts_with("config.kdl:3:5: `path` takes one value"),
        "{errs:?}"
    );
    assert!(
        errs[2].starts_with("config.kdl:4:5: `watch` takes one value"),
        "{errs:?}"
    );
    assert!(
        errs[3].starts_with("config.kdl:5:5: `command` takes one value"),
        "{errs:?}"
    );
}

#[test]
fn path_and_command_are_non_empty_strings() {
    let (_, errs) = sections_of("p {\n    path \"\"\n    command 3\n}\n", &[]);
    assert_eq!(
        errs,
        vec![
            "config.kdl:2:10: `path` must be a non-empty string",
            "config.kdl:3:13: `command` must be a non-empty string",
        ]
    );
}

#[test]
fn a_plugin_section_is_a_block_or_one_boolean_and_takes_no_key() {
    let (_, errs) = sections_of("a\nb 1 2\nc x=1\nd \"key\" {\n    ratio 1\n}\n", &[]);
    assert_eq!(errs.len(), 4, "{errs:?}");
    assert!(
        errs[0].starts_with("config.kdl:1:1: the plugin section `a` is a block, or a single true or false"),
        "{errs:?}"
    );
    assert!(
        errs[1].starts_with("config.kdl:2:1: the plugin section `b` is a block"),
        "{errs:?}"
    );
    assert!(
        errs[2].starts_with("config.kdl:3:1: the plugin section `c` is a block"),
        "{errs:?}"
    );
    assert!(
        errs[3].starts_with("config.kdl:4:3: the plugin section `d` takes no key"),
        "{errs:?}"
    );
}

#[test]
fn a_plugin_name_has_letters_digits_dashes_and_underscores() {
    let (sections, errs) = sections_of("my.plugin {\n}\nok_name-2 {\n}\n", &[]);
    assert_eq!(names(&sections), vec!["ok_name-2"]);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs[0].starts_with("config.kdl:1:1: `my.plugin` is not a plugin name"),
        "{errs:?}"
    );
}

#[test]
fn sections_merge_across_files_like_any_block_and_a_later_shorthand_sets_enabled_on_the_block() {
    let (sections, errs) = sections_of(
        "dwindle {\n    ratio 0.6\n    path \"/a.so\"\n}\noverview {\n    watch true\n}\ninclude \"drop.kdl\"\n",
        &[("drop.kdl", "dwindle {\n    enabled false\n}\noverview false\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(names(&sections), vec!["dwindle", "overview"]);
    assert_eq!(sections[0].enabled, Some(false));
    assert_eq!(
        sections[0].path.as_deref(),
        Some("/a.so"),
        "the main file's path is kept"
    );
    assert_eq!(sections[1].enabled, Some(false));
    assert_eq!(
        sections[1].watch,
        Some(true),
        "the shorthand sets `enabled` and keeps the block's other keys"
    );
}

#[test]
fn a_property_on_a_plugin_block_is_refused_when_the_file_is_read() {
    let home = Home::new();
    home.write("config.kdl", "my-tiler path=\"/x.so\" {\n    ratio 1\n}\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:1:10: properties are not allowed on a block; write them as children"]
    );
}

fn section(name: &str, enabled: Option<bool>) -> PluginSection {
    let home = Home::new();
    home.write("config.kdl", "x {\n}\n");
    let loaded = home.load();
    PluginSection {
        name: name.to_owned(),
        span: loaded.nodes[0].span,
        enabled,
        path: None,
        command: None,
        isolate: None,
        watch: None,
    }
}

#[test]
fn a_bundled_plugin_is_on_unless_its_section_says_enabled_false() {
    let bundled = ["dwindle", "overview"];
    assert!(is_enabled("dwindle", None, &bundled), "no section: on");
    assert!(
        is_enabled("dwindle", Some(&section("dwindle", None)), &bundled),
        "a block with settings: on"
    );
    assert!(is_enabled("dwindle", Some(&section("dwindle", Some(true))), &bundled));
    assert!(!is_enabled(
        "overview",
        Some(&section("overview", Some(false))),
        &bundled
    ));
}

#[test]
fn a_plugin_that_is_not_bundled_is_on_when_its_section_exists() {
    let bundled = ["dwindle"];
    assert!(!is_enabled("firefox-rules", None, &bundled), "no section: off");
    assert!(is_enabled(
        "firefox-rules",
        Some(&section("firefox-rules", None)),
        &bundled
    ));
    assert!(is_enabled(
        "firefox-rules",
        Some(&section("firefox-rules", Some(true))),
        &bundled
    ));
    assert!(!is_enabled(
        "firefox-rules",
        Some(&section("firefox-rules", Some(false))),
        &bundled
    ));
}

#[test]
fn no_plugin_is_bundled_yet() {
    assert!(gnoblin_kdl::BUNDLED.is_empty(), "phase 4 fills the list");
    assert!(!is_enabled("dwindle", None, gnoblin_kdl::BUNDLED));
}

#[test]
fn a_bare_or_hash_boolean_casts_and_a_quoted_one_is_refused_with_how_to_write_it() {
    let (sections, errs) = sections_of("p {\n    enabled false\n    watch #true\n}\nq false\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!((sections[0].enabled, sections[0].watch), (Some(false), Some(true)));
    assert_eq!(sections[1].enabled, Some(false));
    let (sections, errs) = sections_of(
        "p {\n    enabled \"true\"\n}\nq \"false\"\nr {\n    watch \"yes\"\n}\n",
        &[],
    );
    assert!(sections.is_empty());
    assert_eq!(
        errs,
        vec![
            "config.kdl:2:13: expected true or false; \"true\" in quotes is a string, write true",
            "config.kdl:4:3: expected true or false; \"false\" in quotes is a string, write false",
            "config.kdl:6:11: expected true or false, not \"yes\"",
        ]
    );
}
