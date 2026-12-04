//! Plugin sections: every top-level block that is not a core section, its reserved keys, the leaf shorthand, and the rule for
//! whether a plugin is on.

mod common;

use common::{Home, errors};
use gnoblin_kdl::{PluginSection, PluginSet, is_enabled, read_sections};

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
fn every_bundled_plugin_is_on_without_a_section_and_off_with_name_false() {
    assert!(!gnoblin_kdl::BUNDLED.is_empty());
    for name in gnoblin_kdl::BUNDLED {
        assert!(is_enabled(name, None, gnoblin_kdl::BUNDLED), "{name}");
        assert!(
            !is_enabled(name, Some(&section(name, Some(false))), gnoblin_kdl::BUNDLED),
            "{name}"
        );
    }
    // Another plugin is on only with a section.
    assert!(!is_enabled("dwindle", None, gnoblin_kdl::BUNDLED));
    let (sections, errs) = sections_of("window-menu false\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    let set = PluginSet::new(&sections, gnoblin_kdl::BUNDLED);
    let names: Vec<&str> = set.plugins().iter().map(|entry| entry.name.as_str()).collect();
    let mut expected: Vec<&str> = gnoblin_kdl::BUNDLED
        .iter()
        .copied()
        .filter(|name| *name != "window-menu")
        .collect();
    expected.push("window-menu");
    assert_eq!(
        names, expected,
        "the bundled plugins without a section, then the sections in order"
    );
    assert!(!set.get("window-menu").expect("window-menu").enabled);
    assert!(set.get("launcher").expect("launcher").enabled);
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

/// The set `main` makes with the bundled plugins `bundled`, as (name, enabled) in load order.
fn set_of(main: &str, files: &[(&str, &str)], bundled: &[&str]) -> Vec<(String, bool)> {
    let (sections, errs) = sections_of(main, files);
    assert_eq!(errs, Vec::<String>::new());
    PluginSet::new(&sections, bundled)
        .plugins()
        .iter()
        .map(|plugin| (plugin.name.clone(), plugin.enabled))
        .collect()
}

fn on(names: &[(&str, bool)]) -> Vec<(String, bool)> {
    names
        .iter()
        .map(|(name, enabled)| ((*name).to_owned(), *enabled))
        .collect()
}

#[test]
fn the_load_order_is_the_bundled_plugins_without_a_section_then_every_section_as_first_written() {
    let bundled = ["workspaces", "window-frames", "launcher"];
    assert_eq!(
        set_of("", &[], &bundled),
        on(&[("workspaces", true), ("window-frames", true), ("launcher", true)]),
        "with no section the bundled plugins load in bundled order"
    );
    assert_eq!(
        set_of(
            "my-tiler {\n    path \"/t.so\"\n}\nworkspaces {\n    gaps 4\n}\nfocus-dim true\n",
            &[],
            &bundled
        ),
        on(&[
            ("window-frames", true),
            ("launcher", true),
            ("my-tiler", true),
            ("workspaces", true),
            ("focus-dim", true),
        ]),
        "a bundled plugin with a section takes the section's place, after every bundled plugin without one"
    );
}

#[test]
fn a_section_keeps_the_place_it_was_first_written_at_across_includes() {
    let bundled = ["workspaces"];
    assert_eq!(
        set_of(
            "b true\ninclude \"drop.kdl\"\na {\n    watch true\n}\n",
            &[("drop.kdl", "a true\nb {\n    watch true\n}\n")],
            &bundled
        ),
        on(&[("workspaces", true), ("b", true), ("a", true)]),
    );
}

#[test]
fn a_bundled_plugin_is_on_by_default_and_off_with_its_leaf_or_enabled_false() {
    let bundled = ["workspaces", "window-menu", "launcher"];
    assert_eq!(
        set_of("window-menu false\nlauncher {\n    enabled false\n}\n", &[], &bundled),
        on(&[("workspaces", true), ("window-menu", false), ("launcher", false)]),
    );
    let (sections, _) = sections_of("window-menu false\n", &[]);
    let set = PluginSet::new(&sections, &bundled);
    assert_eq!(
        set.enabled().map(|plugin| plugin.name.as_str()).collect::<Vec<_>>(),
        vec!["workspaces", "launcher"]
    );
    let menu = set.get("window-menu").expect("an off plugin is in the set");
    assert!(menu.bundled && menu.configured && !menu.enabled);
    let first = set.get("workspaces").expect("a bundled default");
    assert!(first.bundled && !first.configured && first.enabled);
}

#[test]
fn a_leaf_and_a_block_of_one_plugin_merge_into_one_entry_whichever_comes_first() {
    let bundled = ["window-menu"];
    let (sections, errs) = sections_of(
        "window-menu {\n    watch true\n}\nwindow-menu false\nmy-tiler false\nmy-tiler {\n    path \"/t.so\"\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    let set = PluginSet::new(&sections, &bundled);
    assert_eq!(set.plugins().len(), 2, "one entry per name: {set:?}");
    let menu = set.get("window-menu").expect("the bundled plugin");
    assert!(
        !menu.enabled && menu.watch,
        "the leaf sets enabled and keeps the block's watch"
    );
    let tiler = set.get("my-tiler").expect("the third-party plugin");
    assert!(!tiler.enabled, "the block keeps the leaf's enabled false");
    assert_eq!(tiler.path.as_deref(), Some("/t.so"));
}

#[test]
fn a_plugin_that_is_not_bundled_is_on_with_a_section_and_off_with_enabled_false() {
    assert_eq!(
        set_of(
            "focus-dim {\n    strength 0.4\n}\nnight-tint {\n    enabled false\n    watch true\n}\nclock true\n",
            &[],
            &[]
        ),
        on(&[("focus-dim", true), ("night-tint", false), ("clock", true)]),
    );
}

#[test]
fn the_load_keys_are_carried_into_the_set_and_unset_flags_are_false() {
    let (sections, _) = sections_of(
        "a {\n    path \"/a.so\"\n    watch true\n}\nb {\n    command \"uv run b.py\"\n    isolate true\n}\n",
        &[],
    );
    let set = PluginSet::new(&sections, &[]);
    let a = set.get("a").expect("a");
    assert_eq!(
        (a.path.as_deref(), a.command.as_deref(), a.isolate, a.watch),
        (Some("/a.so"), None, false, true)
    );
    let b = set.get("b").expect("b");
    assert_eq!(
        (b.path.as_deref(), b.command.as_deref(), b.isolate, b.watch),
        (None, Some("uv run b.py"), true, false)
    );
}

#[test]
fn a_plugin_pushed_from_the_command_line_loads_last_and_replaces_its_name() {
    let (sections, _) = sections_of("dev false\n", &[]);
    let mut set = PluginSet::new(&sections, &["workspaces", "dev"]);
    set.push(gnoblin_kdl::PluginEntry {
        name: "dev".to_owned(),
        enabled: true,
        bundled: false,
        configured: false,
        path: Some("/dev.so".to_owned()),
        command: None,
        isolate: false,
        watch: true,
    });
    assert_eq!(
        set.plugins()
            .iter()
            .map(|plugin| (plugin.name.as_str(), plugin.enabled))
            .collect::<Vec<_>>(),
        vec![("workspaces", true), ("dev", true)]
    );
}
