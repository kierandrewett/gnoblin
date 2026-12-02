//! The `plugins` block: stock expansion, entries, and the rules that differ from the general merge.

mod common;

use common::{Home, errors};
use gnoblin_kdl::{Plugins, Restart, STOCK_PLUGINS};

fn plugins_of(main: &str, files: &[(&str, &str)]) -> (Option<Plugins>, Vec<String>) {
    let home = Home::new();
    home.write("config.kdl", main);
    for (name, text) in files {
        home.write(name, text);
    }
    let loaded = home.load();
    (loaded.plugins.clone(), errors(&loaded))
}

fn names(plugins: &Plugins) -> Vec<&str> {
    plugins.entries.iter().map(|entry| entry.name.as_str()).collect()
}

#[test]
fn stock_expands_in_place_to_the_stock_entries_in_their_fixed_order() {
    let (plugins, errs) = plugins_of("plugins {\n    first\n    stock\n    last\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    let plugins = plugins.expect("a block");
    let mut expect = vec!["first"];
    expect.extend(STOCK_PLUGINS);
    expect.push("last");
    assert_eq!(names(&plugins), expect);
}

#[test]
fn a_stock_entry_can_be_dropped_and_a_later_file_can_drop_one_too() {
    let (plugins, errs) = plugins_of(
        "plugins {\n    stock\n    overview remove=#true\n}\ninclude \"drop.kdl\"\n",
        &[("drop.kdl", "plugins {\n    master remove=#true\n}\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    let names = names(plugins.as_ref().expect("a block")).join(" ");
    assert!(!names.contains("overview") && !names.contains("master"), "{names}");
    assert!(names.contains("dwindle"));
}

#[test]
fn stock_remove_drops_every_stock_entry() {
    let (plugins, _) = plugins_of("plugins {\n    stock\n    mine\n    stock remove=#true\n}\n", &[]);
    assert_eq!(names(&plugins.expect("a block")), vec!["mine"]);
}

#[test]
fn a_second_stock_adds_nothing_and_changes_nothing_that_was_set() {
    let (plugins, _) = plugins_of(
        "plugins {\n    stock\n    master watch=#true\n}\nplugins {\n    stock\n}\n",
        &[],
    );
    let plugins = plugins.expect("a block");
    assert_eq!(names(&plugins).len(), STOCK_PLUGINS.len());
    let master = plugins
        .entries
        .iter()
        .find(|entry| entry.name == "master")
        .expect("master");
    assert_eq!(
        master.watch,
        Some(true),
        "a stock entry written again keeps what an earlier line set"
    );
}

#[test]
fn stock_takes_nothing_but_remove() {
    let (_, errs) = plugins_of("plugins {\n    stock watch=#true\n}\n", &[]);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs[0].starts_with("config.kdl:2:5: `stock` takes no arguments"),
        "{errs:?}"
    );
}

#[test]
fn a_later_entry_merges_its_properties_into_the_earlier_one_and_keeps_its_place() {
    let (plugins, errs) = plugins_of(
        "plugins {\n    focus-dim path=\"~/x.so\"\n    other\n}\ninclude \"drop.kdl\"\n",
        &[("drop.kdl", "plugins {\n    focus-dim watch=#true\n}\n")],
    );
    assert_eq!(errs, Vec::<String>::new());
    let plugins = plugins.expect("a block");
    assert_eq!(names(&plugins), vec!["focus-dim", "other"]);
    let entry = &plugins.entries[0];
    assert_eq!(
        entry.path.as_deref(),
        Some("~/x.so"),
        "a drop-in that adds `watch` does not wipe `path`"
    );
    assert_eq!(entry.watch, Some(true));
}

#[test]
fn a_leaf_over_a_block_entry_keeps_the_command_and_a_block_over_a_leaf_adds_it() {
    let (plugins, errs) = plugins_of(
        "plugins {\n    night-tint {\n        command \"uv\" \"run\" \"t.py\"\n    }\n    clock\n}\ninclude \"more.kdl\"\n",
        &[(
            "more.kdl",
            "plugins {\n    night-tint watch=#true\n    clock {\n        command \"clock\"\n    }\n}\n",
        )],
    );
    assert_eq!(errs, Vec::<String>::new());
    let plugins = plugins.expect("a block");
    assert_eq!(
        plugins.entries[0].command.as_deref(),
        Some(&["uv".to_owned(), "run".to_owned(), "t.py".to_owned()][..])
    );
    assert_eq!(plugins.entries[0].watch, Some(true));
    assert_eq!(plugins.entries[1].command.as_deref(), Some(&["clock".to_owned()][..]));
}

#[test]
fn a_later_command_replaces_the_earlier_one_whole() {
    let (plugins, _) = plugins_of(
        "plugins {\n    p {\n        command \"a\" \"b\"\n    }\n    p {\n        command \"c\"\n    }\n}\n",
        &[],
    );
    assert_eq!(
        plugins.expect("a block").entries[0].command.as_deref(),
        Some(&["c".to_owned()][..])
    );
}

#[test]
fn to_move_an_entry_remove_it_and_add_it_again() {
    let (plugins, _) = plugins_of("plugins {\n    a\n    b\n    c\n    a remove=#true\n    a\n}\n", &[]);
    assert_eq!(names(&plugins.expect("a block")), vec!["b", "c", "a"]);
}

#[test]
fn plugins_reset_replaces_the_whole_list() {
    let (plugins, errs) = plugins_of("plugins {\n    stock\n}\nplugins reset=#true {\n    only\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert_eq!(names(&plugins.expect("a block")), vec!["only"]);
}

#[test]
fn the_block_can_isolate_and_every_entry_property_is_read() {
    let (plugins, errs) = plugins_of(
        "plugins isolate=#true {\n    p path=\"a.so\" watch=#false isolate=#true restart=\"never\"\n    q restart=\"always\"\n    r restart=\"on-failure\"\n}\n",
        &[],
    );
    assert_eq!(errs, Vec::<String>::new());
    let plugins = plugins.expect("a block");
    assert_eq!(plugins.isolate, Some(true));
    assert_eq!(plugins.entries[0].path.as_deref(), Some("a.so"));
    assert_eq!(plugins.entries[0].watch, Some(false));
    assert_eq!(plugins.entries[0].isolate, Some(true));
    assert_eq!(plugins.entries[0].restart, Some(Restart::Never));
    assert_eq!(plugins.entries[1].restart, Some(Restart::Always));
    assert_eq!(plugins.entries[2].restart, Some(Restart::OnFailure));
}

#[test]
fn a_block_with_no_plugins_has_none() {
    let (plugins, errs) = plugins_of("master {\n    ratio 0.5\n}\n", &[]);
    assert_eq!(errs, Vec::<String>::new());
    assert!(plugins.is_none());
}

#[test]
fn every_mistake_in_the_block_is_an_error_with_its_place() {
    for (text, place, expect) in [
        ("plugins 3 {\n}\n", "config.kdl:1:1", "`plugins` takes no argument"),
        ("plugins\n", "config.kdl:1:1", "`plugins` is a block"),
        (
            "plugins color=1 {\n}\n",
            "config.kdl:1:9",
            "`plugins` has no property `color`",
        ),
        (
            "plugins isolate=1 {\n}\n",
            "config.kdl:1:9",
            "`isolate` must be #true or #false, not an integer",
        ),
        (
            "plugins {\n    \"bad name\"\n}\n",
            "config.kdl:2:5",
            "is not a plugin name",
        ),
        ("plugins {\n    p \"x\"\n}\n", "config.kdl:2:7", "takes no argument"),
        (
            "plugins {\n    p path=3\n}\n",
            "config.kdl:2:7",
            "`path` must be a non-empty string",
        ),
        (
            "plugins {\n    p path=\"\"\n}\n",
            "config.kdl:2:7",
            "`path` must be a non-empty string",
        ),
        (
            "plugins {\n    p watch=\"yes\"\n}\n",
            "config.kdl:2:7",
            "`watch` must be #true or #false, not a string",
        ),
        (
            "plugins {\n    p restart=\"sometimes\"\n}\n",
            "config.kdl:2:7",
            "`restart` is \"always\"",
        ),
        (
            "plugins {\n    p colour=1\n}\n",
            "config.kdl:2:7",
            "a plugin entry has no property `colour`",
        ),
        (
            "plugins {\n    p {\n        other 1\n    }\n}\n",
            "config.kdl:3:9",
            "its only child is `command`",
        ),
        (
            "plugins {\n    p {\n        command\n    }\n}\n",
            "config.kdl:3:9",
            "`command` needs the program",
        ),
        (
            "plugins {\n    p {\n        command 1\n    }\n}\n",
            "config.kdl:3:17",
            "`command` is a list of strings, not an integer",
        ),
        (
            "plugins {\n    p {\n    }\n}\n",
            "config.kdl:2:5",
            "needs a `command` child",
        ),
    ] {
        let (_, errs) = plugins_of(text, &[]);
        assert!(
            errs.iter().any(|line| line.starts_with(place) && line.contains(expect)),
            "{text:?} gave {errs:?}, wanted {place}: {expect}"
        );
    }
}

#[test]
fn an_error_in_the_block_names_the_file_it_is_written_in() {
    let (_, errs) = plugins_of(
        "plugins {\n    stock\n}\ninclude \"conf.d/*.kdl\"\n",
        &[("conf.d/90-laptop.kdl", "plugins {\n    p restart=\"x\"\n}\n")],
    );
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].starts_with("conf.d/90-laptop.kdl:2:7"), "{errs:?}");
}

#[test]
fn a_removal_records_where_it_was_written() {
    let home = Home::new();
    home.write("config.kdl", "plugins {\n    focus-dim\n}\ninclude \"conf.d/*.kdl\"\n");
    home.write(
        "conf.d/90-laptop.kdl",
        "plugins {\n    other\n    focus-dim remove=#true\n}\n",
    );
    let loaded = home.load();
    let removal = loaded
        .removed
        .iter()
        .find(|removal| removal.name == "focus-dim")
        .expect("a removal");
    assert_eq!(removal.parents, vec!["plugins".to_owned()]);
    assert_eq!(loaded.sources.locate(removal.span), "conf.d/90-laptop.kdl:3:5");
}
