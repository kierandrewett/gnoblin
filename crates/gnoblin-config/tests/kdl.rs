//! `config.kdl` end to end in the document layer: the lowering table, the schema's collections, the `output` section, plugin
//! sections, the `plugins` block in the document, and a message for every problem that names file, line and column.

use std::fs;
use std::path::PathBuf;

use gnoblin_config::kdl::{Document, read};
use gnoblin_config::{Config, Path, Store, Value};
use gnoblin_kdl::Options;
use tempfile::TempDir;

struct Home {
    dir: TempDir,
}

impl Home {
    fn new() -> Home {
        Home {
            dir: tempfile::tempdir().expect("a temporary directory"),
        }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
        fs::write(&path, text).expect("the file");
        path
    }

    fn read(&self) -> Document {
        read(
            &self.dir.path().join("config.kdl"),
            &Options {
                home: Some(self.dir.path().join("home")),
                ..Options::default()
            },
        )
    }
}

fn document(text: &str) -> Document {
    let home = Home::new();
    home.write("config.kdl", text);
    home.read()
}

fn config(text: &str) -> Config {
    let document = document(text);
    match document.config {
        Some(Ok(config)) => config,
        _ => panic!("the document is refused: {:#?}", document.messages()),
    }
}

fn value_at<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    let mut current = value;
    for key in path {
        current = current
            .as_table()
            .and_then(|table| table.get(*key))
            .unwrap_or_else(|| panic!("no `{key}` in {current:?}"));
    }
    current
}

fn errors(document: &Document) -> Vec<String> {
    document
        .messages()
        .into_iter()
        .filter_map(|line| line.strip_prefix("error: ").map(str::to_owned))
        .collect()
}

fn warnings(document: &Document) -> Vec<String> {
    document
        .messages()
        .into_iter()
        .filter_map(|line| line.strip_prefix("warning: ").map(str::to_owned))
        .collect()
}

// --- The lowering table ---------------------------------------------------------------------------------------------

#[test]
fn a_leaf_with_one_argument_is_the_scalar() {
    let document = document("cursor {\n    size 32\n    theme \"Adwaita\"\n}\ncompositor {\n    debug #true\n}\n");
    let value = &document.value;
    assert_eq!(value_at(value, &["cursor", "size"]), &Value::Integer(32));
    assert_eq!(value_at(value, &["cursor", "theme"]), &Value::string("Adwaita"));
    assert_eq!(value_at(value, &["compositor", "debug"]), &Value::Bool(true));
}

#[test]
fn a_number_with_a_fraction_is_a_float_and_a_whole_number_is_an_integer() {
    let document =
        document("input {\n    mouse {\n        speed 0.5\n    }\n    keyboard {\n        delay 250\n    }\n}\n");
    assert_eq!(
        value_at(&document.value, &["input", "mouse", "speed"]),
        &Value::Float(0.5)
    );
    assert_eq!(
        value_at(&document.value, &["input", "keyboard", "delay"]),
        &Value::Integer(250)
    );
}

#[test]
fn a_leaf_with_several_arguments_is_a_list() {
    let document = document("cursor {\n    providers \"xcursor\" \"hyprcursor\"\n}\n");
    assert_eq!(
        value_at(&document.value, &["cursor", "providers"]),
        &Value::List(vec![Value::string("xcursor"), Value::string("hyprcursor")])
    );
}

#[test]
fn a_list_in_the_schema_is_a_list_even_with_one_argument_or_none() {
    let document = document("cursor {\n    providers \"xcursor\"\n}\nxwayland {\n    grab-access-rules\n}\n");
    assert_eq!(
        value_at(&document.value, &["cursor", "providers"]),
        &Value::List(vec![Value::string("xcursor")])
    );
    assert_eq!(
        value_at(&document.value, &["xwayland", "grab-access-rules"]),
        &Value::List(vec![])
    );
    assert!(document.accepted().is_some(), "{:?}", document.messages());
}

#[test]
fn a_leaf_with_properties_only_is_a_table_and_with_arguments_as_well_it_has_args() {
    let document = document(
        "output \"DP-2\" {\n    position x=3 y=-4\n}\nmy-plugin {\n    thing \"a\" \"b\" colour=\"red\"\n    bare\n}\n",
    );
    assert_eq!(
        value_at(&document.value, &["output", "DP-2", "position"]),
        &Value::table([("x", Value::Integer(3)), ("y", Value::Integer(-4))])
    );
    let thing = value_at(&document.value, &["plugin-sections", "my-plugin", "thing"]);
    assert_eq!(
        thing,
        &Value::table([
            ("colour", Value::string("red")),
            ("args", Value::List(vec![Value::string("a"), Value::string("b")])),
        ])
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin", "bare"]),
        &Value::Bool(true),
        "a bare node is true"
    );
}

#[test]
fn a_block_is_a_table_of_its_children_and_its_properties() {
    let document = document("my-plugin colour=\"red\" {\n    size 3\n}\n");
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin"]),
        &Value::table([("colour", Value::string("red")), ("size", Value::Integer(3))])
    );
}

#[test]
fn a_property_and_a_child_of_one_name_is_an_error_with_a_place() {
    let document = document("my-plugin size=1 {\n    size 3\n}\n");
    assert_eq!(
        errors(&document),
        vec!["config.kdl:2:5: `size` is written both as a property and as a child"]
    );
}

#[test]
fn a_property_named_args_beside_arguments_is_an_error() {
    let document = document("my-plugin {\n    thing 1 2 args=3\n}\n");
    assert_eq!(
        errors(&document),
        vec!["config.kdl:2:15: `args` is the name of the arguments here; use another name for the property"]
    );
}

#[test]
fn keyed_blocks_in_a_plugin_section_are_a_list_in_the_order_written_with_their_key() {
    let document =
        document("my-plugin {\n    rule \"web\" {\n        a 1\n    }\n    rule \"mixer\" {\n        b 2\n    }\n}\n");
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin", "rule"]),
        &Value::List(vec![
            Value::table([("key", Value::string("web")), ("a", Value::Integer(1))]),
            Value::table([("key", Value::string("mixer")), ("b", Value::Integer(2))]),
        ])
    );
}

#[test]
fn a_family_written_with_and_without_a_key_is_an_error() {
    let document = document("my-plugin {\n    rule \"web\" {\n        a 1\n    }\n    rule {\n        b 2\n    }\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:5:5: `rule` is written with a key and without one"),
        "{found:?}"
    );
}

#[test]
fn null_and_a_number_too_big_for_a_setting_are_errors_with_a_place() {
    let document = document("cursor {\n    theme #null\n    size 99999999999999999999999\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:11: `#null` is not a value"),
        "{found:?}"
    );
    assert!(
        found[1].starts_with("config.kdl:3:10: 99999999999999999999999 is outside the range"),
        "{found:?}"
    );
}

// --- Collections the schema declares ---------------------------------------------------------------------------------

#[test]
fn workspaces_are_a_list_in_the_order_written_and_the_key_is_the_id() {
    let config = config(
        "workspaces {\n    workspace \"b\" {\n        name \"Second\"\n    }\n    workspace \"a\" {\n        name \"First\"\n    }\n}\n",
    );
    let ids: Vec<&str> = config
        .workspaces
        .iter()
        .filter_map(|workspace| workspace.id.as_deref())
        .collect();
    assert_eq!(ids, vec!["b", "a"], "insertion order is kept, not sorted order");
    assert_eq!(config.workspaces[1].name.as_deref(), Some("First"));
}

#[test]
fn a_key_and_an_id_that_both_name_a_workspace_are_an_error() {
    let document = document("workspaces {\n    workspace \"a\" {\n        id \"b\"\n        name \"x\"\n    }\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:5: the key \"a\" and `id` both name this entry's id"),
        "{found:?}"
    );
}

#[test]
fn input_sources_are_written_as_source_nodes_and_the_key_is_the_id() {
    let config = config(
        "input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n    source \"us\" {\n        type \"xkb\"\n    }\n}\n",
    );
    let sources = config.input_sources.expect("input sources").sources.expect("sources");
    let ids: Vec<&str> = sources.iter().filter_map(|source| source.id.as_deref()).collect();
    assert_eq!(ids, vec!["gb", "us"]);
}

#[test]
fn a_record_map_takes_entries_by_key_or_by_node_name() {
    let config = config(
        "shortcuts {\n    terminal {\n        binding \"<Super>Return\"\n        command \"foot\"\n    }\n    shortcut \"files\" {\n        binding \"<Super>e\"\n        command \"nautilus\"\n    }\n}\n",
    );
    let names: Vec<&String> = config.shortcuts.as_ref().expect("shortcuts").shortcuts.keys().collect();
    assert_eq!(names, vec!["files", "terminal"]);
}

#[test]
fn a_one_item_command_is_a_list_of_one() {
    let config = config("autostart {\n    bar {\n        command \"waybar\"\n    }\n}\n");
    let entry = &config.autostart.as_ref().expect("autostart").autostart["bar"];
    assert_eq!(entry.command.as_deref(), Some(&["waybar".to_owned()][..]));
}

#[test]
fn gestures_are_a_list_with_the_key_as_the_name_and_a_path_of_points() {
    let config = config(
        // The points of a path repeat, so each needs a key, and a node with a key is a block: `point 1 x=0 y=0 {}`.
        "touchpad-gestures {\n    gesture \"three-right\" {\n        gesture \"swipe\"\n        fingers 3\n        path {\n            point 1 x=0 y=0 {}\n            point 2 x=0.5 y=0 {}\n        }\n        command \"foot\"\n    }\n}\n",
    );
    assert_eq!(config.touchpad_gestures.len(), 1);
    assert_eq!(config.touchpad_gestures[0].name.as_deref(), Some("three-right"));
    assert_eq!(config.touchpad_gestures[0].path.as_ref().map(Vec::len), Some(2));
}

#[test]
fn a_collection_by_keyed_siblings_and_by_one_block_are_both_read() {
    let by_siblings = config("output \"DP-1\" {\n    scale 2\n}\noutput \"DP-2\" {\n    scale 1.5\n}\n");
    let by_block = config("output {\n    DP-1 {\n        scale 2\n    }\n    DP-2 {\n        scale 1.5\n    }\n}\n");
    assert_eq!(by_siblings.output, by_block.output);
    assert_eq!(by_siblings.output.expect("outputs").output.len(), 2);
}

#[test]
fn a_map_entry_with_no_key_is_an_error() {
    let fine = document("output {\n}\noutput \"A\" {\n    scale 1\n}\nautostart \"x\" {\n    command \"y\"\n}\n");
    assert!(errors(&fine).is_empty(), "{:?}", fine.messages());
    // `tablet` inside `input` feeds the `tablets` map, and an entry of a map needs a key.
    let document = document("input {\n    tablet {\n        left-handed #true\n    }\n}\n");
    let found = errors(&document);
    assert!(
        found
            .iter()
            .any(|line| line.starts_with("config.kdl:2:5: an entry of `tablets` needs a key")),
        "{found:?}"
    );
}

#[test]
fn an_entry_written_twice_in_one_collection_is_an_error() {
    let document = document(
        "shortcuts {\n    a {\n        command \"x\"\n        binding \"<Super>a\"\n    }\n    shortcut \"a\" {\n        command \"y\"\n        binding \"<Super>b\"\n    }\n}\n",
    );
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`a` is written twice in `shortcuts`"), "{found:?}");
}

#[test]
fn every_collection_of_the_schema_has_a_shape_the_front_end_reads() {
    use gnoblin_config::generated::SETTINGS;
    use gnoblin_config::{Kind, SHAPES, ShapeKind};
    for setting in SETTINGS {
        let path = if setting.key == "*" {
            setting.section.to_owned()
        } else {
            format!("{}.{}", setting.section, setting.key)
        };
        let wanted = match setting.kind {
            Kind::RecordList(_) => Some(ShapeKind::RecordList),
            Kind::RecordMap(_) => Some(ShapeKind::RecordMap),
            Kind::TextList | Kind::FloatList { .. } | Kind::EnumList(_) => Some(ShapeKind::Scalars),
            _ => None,
        };
        if let Some(wanted) = wanted {
            let shape = SHAPES
                .iter()
                .find(|shape| shape.path == path)
                .unwrap_or_else(|| panic!("{path} is a collection with no shape"));
            assert_eq!(shape.kind, wanted, "{path}");
        }
    }
}

// --- The output section ----------------------------------------------------------------------------------------------

#[test]
fn an_output_section_reads_every_setting() {
    let config = config(
        "output \"DP-2\" {\n    mode \"2560x1440@144\"\n    scale 1.25\n    supersample 2\n    transform \"rotate-90\"\n    position x=0 y=0\n    enabled #false\n    mirror-of \"DP-1\"\n}\n",
    );
    let outputs = &config.output.expect("outputs").output;
    let output = &outputs["DP-2"];
    assert_eq!(output.mode.as_deref(), Some("2560x1440@144"));
    assert_eq!(output.scale, Some(1.25));
    assert_eq!(output.supersample, Some(2));
    assert_eq!(output.enabled, Some(false));
    assert_eq!(output.mirror_of.as_deref(), Some("DP-1"));
    assert_eq!(
        output.position.as_ref().map(|position| (position.x, position.y)),
        Some((Some(0), Some(0)))
    );
}

#[test]
fn a_connector_name_with_a_dot_is_a_key_and_a_span_key() {
    let document = document("output \"DP-1.1\" {\n    scale 9\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:11: output.DP-1.1.scale"),
        "{found:?}"
    );
}

#[test]
fn the_mode_grammar_accepts_preferred_a_size_and_a_size_with_a_rate() {
    for mode in [
        "preferred",
        "1920x1080",
        "2560x1440@144",
        "1920x1080@59.94",
        "3440x1440@100.0",
    ] {
        assert!(gnoblin_config::hooks::valid_mode(mode), "{mode}");
    }
    for mode in [
        "",
        "auto",
        "1920",
        "1920x",
        "x1080",
        "1920x1080@",
        "1920x1080@0",
        "1920x1080@1001",
        "1920x1080@1.2.3",
        "1920x1080@.5",
        "0x10",
        "70000x10",
        "1920 x 1080",
        "1920x1080@60Hz",
    ] {
        assert!(!gnoblin_config::hooks::valid_mode(mode), "{mode:?}");
    }
}

#[test]
fn an_output_mistake_is_an_error_with_its_place() {
    for (text, place, expect) in [
        (
            "output \"A\" {\n    mode \"fast\"\n}\n",
            "config.kdl:2:10",
            "output.A.mode",
        ),
        ("output \"A\" {\n    scale 5\n}\n", "config.kdl:2:11", "output.A.scale"),
        (
            "output \"A\" {\n    scale 0.1\n}\n",
            "config.kdl:2:11",
            "output.A.scale",
        ),
        (
            "output \"A\" {\n    supersample 17\n}\n",
            "config.kdl:2:17",
            "output.A.supersample",
        ),
        (
            "output \"A\" {\n    transform \"upside-down\"\n}\n",
            "config.kdl:2:15",
            "output.A.transform",
        ),
        (
            "output \"A\" {\n    position x=1\n}\n",
            "config.kdl:2:5",
            "output.A.position.y",
        ),
        (
            "output \"A\" {\n    position x=1.5 y=2\n}\n",
            "config.kdl:2:14",
            "output.A.position.x",
        ),
        (
            "output \"A\" {\n    enabled 1\n}\n",
            "config.kdl:2:13",
            "output.A.enabled",
        ),
        (
            "output \"A\" {\n    primary #true\n}\n",
            "config.kdl:2:5",
            "output.A.primary",
        ),
    ] {
        let document = document(text);
        let found = errors(&document);
        assert!(
            found
                .iter()
                .any(|line| line.starts_with(place) && line.contains(expect)),
            "{text:?} gave {found:?}, wanted {place}: {expect}"
        );
    }
}

#[test]
fn an_unknown_key_inside_a_core_section_is_still_an_error() {
    let document = document("cursor {\n    sizee 32\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("config.kdl:2:5: cursor.sizee"), "{found:?}");
}

// --- Spans and files -------------------------------------------------------------------------------------------------

#[test]
fn a_problem_in_an_included_file_names_that_file_and_its_line() {
    let home = Home::new();
    home.write("config.kdl", "cursor {\n    size 24\n}\ninclude \"conf.d/*.kdl\"\n");
    home.write(
        "conf.d/10-theme.kdl",
        "// the cursor theme\ncursor {\n    size 9999\n}\n",
    );
    let document = home.read();
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("conf.d/10-theme.kdl:3:10: cursor.size"),
        "{found:?}"
    );
}

#[test]
fn a_problem_in_a_list_item_names_the_item() {
    let document = document("xwayland {\n    disable-extensions \"nonesuch\"\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:24: xwayland.disable-extensions[1]"),
        "{found:?}"
    );
}

#[test]
fn a_setting_from_an_included_file_is_in_the_document_and_a_later_file_wins() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "include \"theme.kdl\"\ncursor {\n    size 32\n}\ninclude \"late.kdl\"\n",
    );
    home.write("theme.kdl", "cursor {\n    size 24\n    theme \"Bibata\"\n}\n");
    home.write("late.kdl", "cursor {\n    theme \"Adwaita\"\n}\n");
    let config = match home.read().config {
        Some(Ok(config)) => config,
        other => panic!("{other:?}"),
    };
    let cursor = config.cursor.expect("cursor");
    assert_eq!(cursor.size, Some(32));
    assert_eq!(cursor.theme.as_deref(), Some("Adwaita"));
}

#[test]
fn a_file_that_cannot_be_read_gives_no_document_and_the_message_names_it() {
    let document = document("include \"gone.kdl\"\n");
    assert!(document.config.is_none());
    assert!(document.has_errors());
    assert_eq!(document.messages().len(), 1);
    assert!(document.messages()[0].starts_with("error: config.kdl:1:1: cannot include `gone.kdl`"));
}

#[test]
fn an_old_spelling_is_an_error_at_the_place_it_was_written() {
    let document = document("window-management {\n    focus-mode \"sloppy\"\n}\n");
    assert!(document.has_errors());
    let found = document.messages();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("error: config.kdl:2:16: "), "{found:?}");
    assert!(found[0].contains("one of click, hover, hover-strict"), "{found:?}");
}

#[test]
fn the_span_table_is_keyed_by_path_so_a_dot_in_a_key_is_not_a_separator() {
    let document = document("output \"DP-1.1\" {\n    scale 2\n}\n");
    let path = Path::root().key("output").key("DP-1.1").key("scale");
    let span = document.spans.get(&path).expect("a span");
    assert_eq!(document.loaded.sources.locate(span), "config.kdl:2:11");
    let other = Path::root().key("output").key("DP-1").key("1").key("scale");
    assert!(document.spans.get(&other).is_none());
}

// --- Plugin sections and the plugins block --------------------------------------------------------------------------

#[test]
fn a_plugin_section_is_kept_in_the_document_and_does_not_fail_core_validation() {
    let document = document(
        "plugins {\n    stock\n    focus-dim\n}\nmaster {\n    ratio 0.6\n}\nfocus-dim {\n    opacity 0.8\n    exclude \"mpv\"\n}\n",
    );
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "master", "ratio"]),
        &Value::Float(0.6)
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "focus-dim", "exclude"]),
        &Value::string("mpv"),
        "a plugin's schema is the plugin's: the core lowers a one-argument leaf to the scalar"
    );
    assert_eq!(warnings(&document), Vec::<String>::new());
}

#[test]
fn a_section_of_a_removed_plugin_is_a_warning_that_says_where_it_was_removed() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "plugins {\n    stock\n    focus-dim\n}\nfocus-dim {\n    opacity 0.8\n}\ninclude \"conf.d/*.kdl\"\n",
    );
    home.write(
        "conf.d/90-laptop.kdl",
        "plugins {\n    other\n    focus-dim remove=#true\n}\n",
    );
    let document = home.read();
    assert_eq!(
        warnings(&document),
        vec![
            "config.kdl:5:1: `focus-dim` names no enabled plugin (removed at conf.d/90-laptop.kdl:3:5), so the section is unused"
        ]
    );
    assert!(document.accepted().is_some());
}

#[test]
fn a_misspelt_section_is_a_warning_with_a_suggestion_and_is_not_an_error() {
    let document = document("plugins {\n    stock\n}\ndwindel {\n    ratio 0.5\n}\n");
    assert_eq!(
        warnings(&document),
        vec!["config.kdl:4:1: `dwindel` belongs to no plugin; did you mean `dwindle`?"]
    );
    assert!(document.accepted().is_some());
    assert!(
        value_at(&document.value, &["plugin-sections"])
            .as_table()
            .expect("a table")
            .contains_key("dwindel")
    );
}

#[test]
fn a_section_of_nothing_known_is_a_warning_and_is_kept() {
    let document = document("plugins {\n    stock\n}\nunheard-of {\n    x 1\n}\n");
    assert_eq!(
        warnings(&document),
        vec!["config.kdl:4:1: `unheard-of` is no core section and names no enabled plugin, so the section is unused"]
    );
}

#[test]
fn with_no_plugins_block_the_stock_set_owns_its_sections() {
    let document = document("master {\n    ratio 0.5\n}\nbinds {\n}\nfocus-dim {\n    x 1\n}\n");
    assert_eq!(
        warnings(&document),
        vec!["config.kdl:6:1: `focus-dim` is no core section and names no enabled plugin, so the section is unused"]
    );
}

#[test]
fn a_plugin_may_not_take_the_name_of_a_core_section() {
    let document = document("plugins {\n    cursor\n    workspaces\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:5: the plugin `cursor` has the name of a core section"),
        "{found:?}"
    );
}

#[test]
fn the_plugins_block_is_in_the_document_in_load_order() {
    let document = document(
        "plugins isolate=#true {\n    first path=\"~/a.so\" watch=#true\n    second {\n        command \"uv\" \"run\" \"x.py\"\n    }\n    third restart=\"never\"\n}\n",
    );
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    let plugins = value_at(&document.value, &["plugins"]);
    assert_eq!(value_at(plugins, &["isolate"]), &Value::Bool(true));
    let entries = value_at(plugins, &["entries"]).as_list().expect("a list");
    let names: Vec<&str> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .as_table()
                .and_then(|table| table.get("name"))
                .and_then(Value::as_str)
        })
        .collect();
    assert_eq!(
        names,
        vec!["first", "second", "third"],
        "load order, which a table would sort"
    );
    assert_eq!(value_at(&entries[0], &["path"]), &Value::string("~/a.so"));
    assert_eq!(
        value_at(&entries[1], &["command"]),
        &Value::List(vec![Value::string("uv"), Value::string("run"), Value::string("x.py")])
    );
    assert_eq!(value_at(&entries[2], &["restart"]), &Value::string("never"));
}

#[test]
fn a_mistake_in_the_plugins_block_is_an_error_naming_its_place_and_no_document() {
    let document = document("plugins {\n    p restart=\"sometimes\"\n}\ncursor {\n    size 24\n}\n");
    assert!(document.config.is_none());
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:7: `restart` is \"always\""),
        "{found:?}"
    );
}

#[test]
fn plugin_sections_and_plugins_are_stored_and_come_back_from_the_last_good_store() {
    let document = document(
        "plugins {\n    stock\n    mine\n}\nmine {\n    rule \"a\" {\n        x 1\n    }\n}\ncursor {\n    size 30\n}\n",
    );
    let config = document.accepted().expect("an accepted document").clone();
    let state = tempfile::tempdir().expect("a state directory");
    let store = Store::new(state.path());
    let source = PathBuf::from("/home/u/.config/gnoblin/config.kdl");
    store.save(&source, &config).expect("saved");
    let back = store.load(&source).expect("read back").config;
    assert_eq!(back.document(), config.document());
    assert_eq!(back.cursor.as_ref().and_then(|cursor| cursor.size), Some(30));
    let sections = value_at(back.document(), &["plugin-sections", "mine", "rule"]);
    assert_eq!(sections.as_list().map(<[Value]>::len), Some(1));
    assert!(
        value_at(back.document(), &["plugins", "entries"])
            .as_list()
            .is_some_and(|list| list.len() > 2)
    );
}

#[test]
fn the_name_the_document_keeps_plugin_sections_under_is_reserved() {
    let document = document("plugin-sections {\n    x 1\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:1:1: `plugin-sections` is the name"),
        "{found:?}"
    );
}

#[test]
fn the_dx_example_core_part_is_accepted() {
    // The first example of PluginDX.md, with what is still a core section here: input, input-sources, output, plugins.
    let text = "include optional=#true \"colours.kdl\"\n\
input {\n    keyboard {\n        delay 250               // ms before a held key repeats\n        repeat-interval 33\n    }\n    touchpad {\n        tap-to-click #true\n        natural-scroll #true\n    }\n}\n\
input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n    source \"us\" {\n        type \"xkb\"\n    }\n}\n\
output \"DP-2\" {\n    mode \"2560x1440@144\"\n    position x=0 y=0\n}\n\
plugins {\n    stock\n    overview remove=#true\n    focus-dim\n}\n\
master {\n    ratio 0.55\n}\n\
include \"conf.d/*.kdl\"\n";
    let document = document(text);
    assert!(document.accepted().is_some(), "{:#?}", document.messages());
}

#[test]
fn salvage_keeps_the_sections_that_validate_when_one_does_not() {
    let document = document("cursor {\n    size 24\n}\ncompositor {\n    blur \"bright\"\n}\n");
    assert!(document.config.as_ref().is_some_and(Result::is_err));
    let salvaged = document.salvage().expect("nothing blocked the lowering");
    assert_eq!(salvaged.config.cursor.as_ref().and_then(|cursor| cursor.size), Some(24));
    assert!(salvaged.config.compositor.is_none());
    let report = salvaged.report.expect("what was dropped is reported");
    assert_eq!(report.problems().len(), 1);
    assert!(
        document
            .describe(&report.problems()[0])
            .starts_with("config.kdl:5:10: compositor.blur")
    );
}
