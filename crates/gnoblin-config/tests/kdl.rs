//! `config.kdl` end to end in the document layer: the lowering table, the schema's collections, booleans written `true` and
//! `false`, the `output` section, plugin sections, and a message for every problem that names file, line and column.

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
    let document = document("cursor {\n    size 32\n    theme \"Adwaita\"\n}\ncompositor {\n    debug true\n}\n");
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
fn a_block_is_a_table_of_its_children() {
    let document = document("my-plugin {\n    colour \"red\"\n    size 3\n}\n");
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin"]),
        &Value::table([("colour", Value::string("red")), ("size", Value::Integer(3))])
    );
}

#[test]
fn a_property_on_a_block_is_refused_with_its_place_and_nothing_is_lowered() {
    let document = document("my-plugin size=1 {\n    size 3\n}\n");
    assert_eq!(
        errors(&document),
        vec!["config.kdl:1:11: properties are not allowed on a block; write them as children"]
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
fn entries_with_a_key_and_properties_are_keyed_entries_beside_keyed_blocks() {
    let document = document(
        "my-plugin {\n    gesture \"four-up\" {\n        fingers 4\n    }\n    gesture \"mute\" gesture=\"pinch\" fingers=3\n    gesture \"again\" gesture=\"pinch\" fingers=3\n}\n",
    );
    assert_eq!(errors(&document), Vec::<String>::new());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin", "gesture"]),
        &Value::List(vec![
            Value::table([("key", Value::string("four-up")), ("fingers", Value::Integer(4))]),
            Value::table([
                ("key", Value::string("mute")),
                ("gesture", Value::string("pinch")),
                ("fingers", Value::Integer(3)),
            ]),
            Value::table([
                ("key", Value::string("again")),
                ("gesture", Value::string("pinch")),
                ("fingers", Value::Integer(3)),
            ]),
        ])
    );
}

#[test]
fn leaves_of_one_name_in_a_plugin_section_are_a_list_in_the_order_written() {
    // Bare entries beside a keyed one are one list (the merge used to keep only the last bare `workspace`), and so is a setting
    // written twice, which the plugin's reader of one setting refuses.
    let document = document(
        "my-plugin {\n    workspace \"a\"\n    workspace \"b\"\n    workspace \"c\" {\n        name \"C\"\n    }\n    radius 5\n    radius 10\n}\n",
    );
    assert_eq!(errors(&document), Vec::<String>::new());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin", "workspace"]),
        &Value::List(vec![
            Value::string("a"),
            Value::string("b"),
            Value::table([("key", Value::string("c")), ("name", Value::string("C"))]),
        ])
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "my-plugin", "radius"]),
        &Value::List(vec![Value::Integer(5), Value::Integer(10)])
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

#[test]
fn nan_and_infinity_are_errors_with_the_place_they_were_written() {
    let document = document(
        "input {\n    mouse {\n        speed #nan\n    }\n    touchpad {\n        speed #inf\n    }\n}\ncursor {\n    size #-inf\n}\n",
    );
    let mut found = errors(&document);
    found.sort();
    assert_eq!(
        found,
        vec![
            "config.kdl:10:10: cursor.size: expected a finite number",
            "config.kdl:3:15: input.mouse.speed: expected a finite number",
            "config.kdl:6:15: input.touchpad.speed: expected a finite number",
        ]
    );
    assert!(document.accepted().is_none());
}

// --- Collections the schema declares ---------------------------------------------------------------------------------

#[test]
fn the_workspaces_section_is_a_removed_section_a_warning_and_dropped() {
    let document =
        document("workspaces {\n    workspace \"a\" {\n        name \"A\"\n    }\n}\ncursor {\n    size 32\n}\n");
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    let found = warnings(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with(
            "config.kdl:1:1: `workspaces` is a removed section, and it does nothing: it moved to the bundled \
             `workspace-switcher` plugin's block, `workspace-switcher { workspace ... }`"
        ),
        "{found:?}"
    );
    assert!(
        document.plugins.iter().all(|section| section.name != "workspaces"),
        "it is no plugin section either"
    );
    assert_eq!(
        value_at(&document.value, &["cursor", "size"]),
        &Value::Integer(32),
        "the rest of the file applies"
    );
}

#[test]
fn a_key_and_an_id_that_both_name_an_input_source_are_an_error() {
    let document = document("input-sources {\n    source \"a\" {\n        id \"b\"\n        type \"xkb\"\n    }\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    // The message points at the `id` that names the entry a second time.
    assert!(
        found[0].starts_with("config.kdl:3:9: the key \"a\" and `id` both name this entry's id"),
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
    let config =
        config("output {\n    DP-1 {\n        scale 2\n    }\n    output \"DP-2\" {\n        scale 1.5\n    }\n}\n");
    let names: Vec<&String> = config.output.as_ref().expect("outputs").output.keys().collect();
    assert_eq!(names, vec!["DP-1", "DP-2"]);
}

#[test]
fn a_one_item_list_is_a_list_of_one() {
    let config = config("xwayland {\n    grab-access-rules \"Xephyr\"\n}\n");
    let rules = config
        .xwayland
        .as_ref()
        .and_then(|xwayland| xwayland.grab_access_rules.as_deref());
    assert_eq!(rules, Some(&["Xephyr".to_owned()][..]));
}

#[test]
fn access_profiles_are_read_by_name_with_their_globs() {
    let config = config(
        "access {\n    profile \"app\" {\n        allow \"wl_*\" \"xdg_*\"\n    }\n    profile \"privileged\" {\n        allow \"*\"\n        deny \"zwlr_gamma*\"\n    }\n}\n",
    );
    let profiles = config
        .access
        .as_ref()
        .and_then(|access| access.profile.as_ref())
        .expect("profiles");
    assert_eq!(profiles.len(), 2);
    assert_eq!(
        profiles["app"].allow.as_deref(),
        Some(&["wl_*".to_owned(), "xdg_*".to_owned()][..])
    );
    assert_eq!(profiles["app"].deny, None);
    assert_eq!(profiles["privileged"].allow.as_deref(), Some(&["*".to_owned()][..]));
    assert_eq!(
        profiles["privileged"].deny.as_deref(),
        Some(&["zwlr_gamma*".to_owned()][..])
    );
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
    let fine = document("output {\n}\noutput \"A\" {\n    scale 1\n}\n");
    assert!(errors(&fine).is_empty(), "{:?}", fine.messages());
    // `tablet` inside `input` feeds the `tablets` map, and an entry of a map needs a key.
    let document = document("input {\n    tablet {\n        left-handed true\n    }\n}\n");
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
    let document =
        document("output {\n    DP-1 {\n        scale 2\n    }\n    output \"DP-1\" {\n        scale 1.5\n    }\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`DP-1` is written twice in `output`"), "{found:?}");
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
        "output \"DP-2\" {\n    mode \"2560x1440@144\"\n    scale 1.25\n    supersample 2\n    transform \"rotate-90\"\n    position x=0 y=0\n    enabled false\n    mirror-of \"DP-1\"\n}\n",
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
            "output.A.enabled: expected true or false, not 1",
        ),
        (
            "output \"A\" {\n    primary true\n}\n",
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

/// An output written as a keyed block (file A), as a block entry (file B) and as a keyed block again (file C) is one entry
/// to which the files are applied in the order they are included.
fn three_files(c_extra: &str) -> Config {
    let home = Home::new();
    home.write(
        "config.kdl",
        "include \"a.kdl\"\ninclude \"b.kdl\"\ninclude \"c.kdl\"\n",
    );
    home.write(
        "a.kdl",
        "output \"DP-1\" {\n    scale 2\n    mode \"1920x1080@60\"\n}\n",
    );
    home.write("b.kdl", "output {\n    DP-1 {\n        scale 1.5\n    }\n}\n");
    home.write(
        "c.kdl",
        &format!("output \"DP-1\" {{\n    position x=0 y=0\n{c_extra}}}\n"),
    );
    match home.read().config {
        Some(Ok(config)) => config,
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_output_written_as_keyed_block_block_entry_and_keyed_block_is_applied_file_by_file() {
    let config = three_files("");
    let output = &config.output.expect("outputs").output["DP-1"];
    assert_eq!(output.mode.as_deref(), Some("1920x1080@60"));
    assert_eq!(output.scale, Some(1.5));
    assert_eq!(
        output.position.as_ref().map(|position| (position.x, position.y)),
        Some((Some(0), Some(0)))
    );
}

#[test]
fn the_last_file_wins_a_setting_all_three_forms_write() {
    let config = three_files("    scale 3\n");
    let output = &config.output.expect("outputs").output["DP-1"];
    assert_eq!(output.scale, Some(3.0));
    assert_eq!(output.mode.as_deref(), Some("1920x1080@60"));
}

/// The files of `files` (config.kdl first), read.
fn files(files: &[(&str, &str)]) -> Document {
    let home = Home::new();
    for (name, text) in files {
        home.write(name, text);
    }
    home.read()
}

fn accepted(document: &Document) -> &Config {
    document
        .accepted()
        .unwrap_or_else(|| panic!("{:?}", document.messages()))
}

/// Where the value at `path` was written, as `file:line:column`. A segment that is a number is a list index.
fn written_at(document: &Document, path: &[&str]) -> String {
    let path = path.iter().fold(Path::root(), |path, key| match key.parse::<usize>() {
        Ok(index) => path.entry(index),
        Err(_) => path.key(key),
    });
    let span = document.spans.get(&path).expect("a span");
    document.loaded.sources.locate(span)
}

#[test]
fn a_file_that_rewrites_everything_an_earlier_keyed_block_wrote_still_beats_a_block_entry_between_them() {
    let document = files(&[
        (
            "config.kdl",
            "include \"a.kdl\"\ninclude \"b.kdl\"\ninclude \"c.kdl\"\n",
        ),
        ("a.kdl", "output \"DP-1\" {\n    scale 2\n}\n"),
        ("b.kdl", "output {\n    DP-1 {\n        scale 1.5\n    }\n}\n"),
        ("c.kdl", "output \"DP-1\" {\n    scale 3\n}\n"),
    ]);
    assert_eq!(
        accepted(&document).output.as_ref().expect("outputs").output["DP-1"].scale,
        Some(3.0)
    );
    assert_eq!(written_at(&document, &["output", "DP-1", "scale"]), "c.kdl:2:11");

    // The same for a list: a source written keyed, in the block form, and keyed again.
    let document = files(&[
        (
            "config.kdl",
            "include \"a.kdl\"\ninclude \"b.kdl\"\ninclude \"c.kdl\"\n",
        ),
        (
            "a.kdl",
            "input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n}\n",
        ),
        (
            "b.kdl",
            "input-sources {\n    sources {\n        source \"gb\" {\n            type \"ibus\"\n        }\n    }\n}\n",
        ),
        (
            "c.kdl",
            "input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n}\n",
        ),
    ]);
    let config = accepted(&document);
    let sources = config
        .input_sources
        .as_ref()
        .and_then(|input| input.sources.as_ref())
        .expect("sources");
    assert_eq!(sources.len(), 1, "one source: {sources:?}");
    assert_eq!(
        value_at(config.document(), &["input-sources", "sources"])
            .as_list()
            .expect("a list")[0]
            .as_table()
            .and_then(|table| table.get("type")),
        Some(&Value::string("xkb")),
        "c.kdl is the last to write the type"
    );
    assert_eq!(
        written_at(&document, &["input-sources", "sources", "0", "type"]),
        "c.kdl:3:14"
    );
}

#[test]
fn a_nested_block_merged_across_files_is_applied_where_each_file_stands() {
    let document = files(&[
        (
            "config.kdl",
            "include \"a.kdl\"\ninclude \"b.kdl\"\ninclude \"c.kdl\"\n",
        ),
        (
            "a.kdl",
            "output \"DP-1\" {\n    position {\n        x 0\n        y 0\n    }\n}\n",
        ),
        (
            "b.kdl",
            "output {\n    DP-1 {\n        position {\n            x 100\n            y 100\n        }\n    }\n}\n",
        ),
        ("c.kdl", "output \"DP-1\" {\n    position {\n        y 5\n    }\n}\n"),
    ]);
    let output = &accepted(&document).output.as_ref().expect("outputs").output["DP-1"];
    assert_eq!(
        output.position.as_ref().map(|position| (position.x, position.y)),
        Some((Some(100), Some(5)))
    );
    assert_eq!(
        written_at(&document, &["output", "DP-1", "position", "x"]),
        "b.kdl:4:15"
    );
    assert_eq!(
        written_at(&document, &["output", "DP-1", "position", "y"]),
        "c.kdl:3:11"
    );
}

#[test]
fn lines_of_config_kdl_after_an_include_beat_that_include() {
    let document = files(&[
        (
            "config.kdl",
            "output \"DP-1\" {\n    scale 2\n}\ninclude \"b.kdl\"\noutput \"DP-1\" {\n    scale 3\n}\n",
        ),
        ("b.kdl", "output {\n    DP-1 {\n        scale 1.5\n    }\n}\n"),
    ]);
    assert_eq!(
        accepted(&document).output.as_ref().expect("outputs").output["DP-1"].scale,
        Some(3.0)
    );
    assert_eq!(written_at(&document, &["output", "DP-1", "scale"]), "config.kdl:6:11");

    // And a line before the include loses to it.
    let document = files(&[
        ("config.kdl", "output \"DP-1\" {\n    scale 2\n}\ninclude \"b.kdl\"\n"),
        ("b.kdl", "output {\n    DP-1 {\n        scale 1.5\n    }\n}\n"),
    ]);
    assert_eq!(
        accepted(&document).output.as_ref().expect("outputs").output["DP-1"].scale,
        Some(1.5)
    );
}

#[test]
fn an_entry_written_twice_in_one_file_is_an_error_whatever_an_earlier_file_wrote() {
    // b.kdl writes DP-1 twice, once in each form, after a.kdl wrote it.
    let document = files(&[
        ("config.kdl", "include \"a.kdl\"\ninclude \"b.kdl\"\n"),
        ("a.kdl", "output \"DP-1\" {\n    scale 2\n}\n"),
        (
            "b.kdl",
            "output {\n    DP-1 {\n        scale 1\n    }\n}\noutput \"DP-1\" {\n    scale 1.5\n}\n",
        ),
    ]);
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("b.kdl:6:1: `DP-1` is written twice in `output`"),
        "{found:?}"
    );

    // A list entry written twice in one file, after an earlier file wrote it with an empty block.
    let document = files(&[
        ("config.kdl", "include \"a.kdl\"\ninclude \"b.kdl\"\n"),
        ("a.kdl", "input-sources {\n    source \"gb\" {\n    }\n}\n"),
        (
            "b.kdl",
            "input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n    source \"gb\" {\n        type \"ibus\"\n    }\n}\n",
        ),
    ]);
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("b.kdl:5:5: `gb` is written twice in `sources`"),
        "{found:?}"
    );
}

#[test]
fn a_problem_in_an_entry_three_files_wrote_names_the_file_that_wrote_it() {
    let document = files(&[
        (
            "config.kdl",
            "include \"a.kdl\"\ninclude \"b.kdl\"\ninclude \"c.kdl\"\n",
        ),
        (
            "a.kdl",
            "input-sources {\n    source \"a\" {\n        type \"xkb\"\n    }\n}\n",
        ),
        (
            "b.kdl",
            "input-sources {\n    source \"a\" {\n        id \"b\"\n    }\n}\n",
        ),
        (
            "c.kdl",
            "input-sources {\n    source \"a\" {\n        type \"ibus\"\n    }\n}\n",
        ),
    ]);
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("b.kdl:3:9: the key \"a\" and `id` both name this entry's id"),
        "{found:?}"
    );

    // A value of a list entry that three files wrote is named in the file that wrote it last.
    let document = files(&[
        (
            "config.kdl",
            "include \"a.kdl\"\ninclude \"b.kdl\"\ninclude \"c.kdl\"\n",
        ),
        (
            "a.kdl",
            "input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n}\n",
        ),
        (
            "b.kdl",
            "input-sources {\n    sources {\n        source \"gb\" {\n            type \"nonsense\"\n        }\n    }\n}\n",
        ),
        ("c.kdl", "input-sources {\n    source \"gb\" {\n    }\n}\n"),
    ]);
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{:?}", document.messages());
    assert!(found[0].starts_with("b.kdl:4:18: "), "{found:?}");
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
    let document = document("input {\n    touchpad {\n        tap-button-map \"lrm\"\n    }\n}\n");
    assert!(document.has_errors());
    let found = document.messages();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("error: config.kdl:3:24: "), "{found:?}");
    assert!(
        found[0].contains("one of default, left-right-middle, left-middle-right"),
        "{found:?}"
    );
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

// --- Booleans ---------------------------------------------------------------------------------------------------------

#[test]
fn a_boolean_setting_is_true_or_false_written_bare_or_with_a_hash() {
    for (written, expect) in [("true", true), ("#true", true), ("false", false), ("#false", false)] {
        let document = document(&format!("compositor {{\n    debug {written}\n}}\n"));
        assert!(document.accepted().is_some(), "{written}: {:?}", document.messages());
        assert_eq!(
            value_at(&document.value, &["compositor", "debug"]),
            &Value::Bool(expect),
            "{written}"
        );
    }
}

#[test]
fn a_word_that_is_not_true_or_false_is_refused_where_the_schema_wants_a_boolean() {
    for (written, shown) in [
        ("\"yes\"", "\"yes\""),
        ("yes", "\"yes\""),
        ("on", "\"on\""),
        ("\"True\"", "\"True\""),
        ("1", "1"),
        ("0.5", "0.5"),
    ] {
        let document = document(&format!("compositor {{\n    debug {written}\n}}\n"));
        assert_eq!(
            errors(&document),
            vec![format!(
                "config.kdl:2:11: compositor.debug: expected true or false, not {shown}"
            )],
            "{written}"
        );
        assert!(document.config.is_none(), "an error stops validation");
    }
}

#[test]
fn a_boolean_setting_with_no_value_is_refused_and_says_how_to_write_it() {
    let document = document("compositor {\n    debug\n}\n");
    assert_eq!(
        errors(&document),
        vec!["config.kdl:2:5: `debug` needs a value: write `debug true` or `debug false`"]
    );
}

#[test]
fn booleans_are_read_in_records_collections_and_maps_of_booleans() {
    let config = config(
        "output \"DP-2\" {\n    enabled false\n}\nprotocols {\n    wlr-layer-shell false\n}\ninput {\n    keyboard {\n        accessibility {\n            bounce-keys {\n                enabled true\n            }\n        }\n    }\n}\n",
    );
    assert_eq!(
        value_at(config.document(), &["output", "DP-2", "enabled"]),
        &Value::Bool(false)
    );
    assert_eq!(
        value_at(config.document(), &["protocols", "wlr-layer-shell"]),
        &Value::Bool(false)
    );
    assert_eq!(
        value_at(
            config.document(),
            &["input", "keyboard", "accessibility", "bounce-keys", "enabled"]
        ),
        &Value::Bool(true)
    );
}

#[test]
fn a_boolean_that_also_takes_inherit_keeps_that_word_and_names_all_three_when_it_refuses() {
    let inherit = config(
        "input {\n    keyboard {\n        accessibility {\n            bounce-keys {\n                enabled inherit\n            }\n        }\n    }\n}\n",
    );
    assert_eq!(
        value_at(
            inherit.document(),
            &["input", "keyboard", "accessibility", "bounce-keys", "enabled"]
        ),
        &Value::string("inherit")
    );
    let refused = document(
        "input {\n    keyboard {\n        accessibility {\n            bounce-keys {\n                enabled \"maybe\"\n            }\n        }\n    }\n}\n",
    );
    assert_eq!(
        errors(&refused),
        vec![
            "config.kdl:5:25: input.keyboard.accessibility.bounce-keys.enabled: expected true, false or \"inherit\", not \"maybe\""
        ]
    );
}

// --- Plugin sections --------------------------------------------------------------------------------------------------

#[test]
fn a_plugin_section_is_kept_in_the_document_and_does_not_fail_core_validation() {
    let document = document(
        "dwindle {\n    ratio 0.6\n}\nfocus-dim {\n    opacity 0.8\n    exclude \"mpv\"\n    enabled true\n}\nclock-sync {\n    server \"pool.ntp.org\"\n    utc true\n}\ncursor {\n    size 24\n}\n",
    );
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "dwindle", "ratio"]),
        &Value::Float(0.6)
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "focus-dim", "exclude"]),
        &Value::string("mpv"),
        "a plugin's schema is the plugin's: the core lowers a one-argument leaf to the scalar"
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "focus-dim", "enabled"]),
        &Value::Bool(true),
        "a reserved key is a boolean"
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "clock-sync"]),
        &Value::table([("server", Value::string("pool.ntp.org")), ("utc", Value::Bool(true))]),
        "a plugin's own bare boolean is a boolean"
    );
    assert_eq!(warnings(&document), Vec::<String>::new());
}

/// `watch` was a host key of a plugin section; every enabled plugin's file is watched now. A file that still says it is accepted
/// with a warning that names the key and its place, and the key is in neither the host's keys nor the plugin's.
#[test]
fn watch_in_a_plugin_section_is_a_removed_key_a_warning_and_dropped() {
    let document = document("focus-dim {\n    opacity 0.8\n    watch true\n}\n");
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "focus-dim"]),
        &Value::table([("opacity", Value::Float(0.8))]),
        "the plugin's own key stays and `watch` is dropped"
    );
    let found = warnings(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:3:5: `watch` is a removed key of the plugin section `focus-dim`"),
        "{found:?}"
    );
}

/// `compositor.blur` was a core setting nothing read; the blur behind windows is the `blur` plugin's. A file that still says
/// it is accepted with a warning that names it and the plugin's section, and the rest of `compositor` is kept.
#[test]
fn compositor_blur_is_a_removed_setting_a_warning_that_names_the_blur_plugin_and_dropped() {
    let document = document("compositor {\n    blur \"on\"\n    debug true\n}\n");
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["compositor"]),
        &Value::table([("debug", Value::Bool(true))]),
        "the section's other setting stays and `blur` is dropped"
    );
    let found = warnings(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:2:5: `compositor.blur` is a removed key, and this line does nothing: the blur behind windows is the bundled `blur` plugin's"),
        "{found:?}"
    );
    assert!(found[0].contains("`blur { radius 12 }`"), "{found:?}");
}

/// The visual bell moved from `compositor` to the opt-in `visual-bell` plugin. A file with the old keys still loads; each old
/// key is a warning that says exactly what to write at the top level, and is dropped, so the flash is not lost silently.
#[test]
fn the_old_visual_bell_keys_of_compositor_are_removed_keys_that_say_what_to_write() {
    let document = document(
        "compositor {\n    renderer \"software\"\n    visual-bell true\n    visual-bell-type \"frame-flash\"\n}\n",
    );
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["compositor"]),
        &Value::table([("renderer", Value::string("software"))]),
        "the other keys of the section stay and the old ones are dropped"
    );
    assert_eq!(
        warnings(&document),
        vec![
            "config.kdl:3:5: `compositor.visual-bell` is a removed key, and this line does nothing: the visual bell is the \
             bundled plugin `visual-bell`, off until its section exists: write `visual-bell true` at the top level; then \
             delete this line",
            "config.kdl:4:5: `compositor.visual-bell-type` is a removed key, and this line does nothing: the visual bell is \
             the bundled plugin `visual-bell`: write `visual-bell type=\"frame-flash\"` at the top level (it turns the flash \
             on); then delete this line",
        ]
    );
}

/// A plugin section written as properties is the block of those keys: `visual-bell type="frame-flash"`.
#[test]
fn a_plugin_section_of_properties_is_the_block_of_those_keys() {
    let document = document("visual-bell type=\"frame-flash\"\n");
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "visual-bell"]),
        &Value::table([("type", Value::string("frame-flash"))])
    );
    assert!(document.plugin_set().get("visual-bell").expect("the section").enabled);
    assert!(
        !self::document("")
            .plugin_set()
            .get("visual-bell")
            .expect("bundled")
            .enabled
    );
}

#[test]
fn a_window_management_key_that_moved_to_window_state_is_a_removed_key_a_warning_and_dropped() {
    let document = document(
        "window-management {\n    focus-mode \"hover\"\n    check-alive-timeout 8000\n    attach-modal-dialogs true\n}\n",
    );
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["window-management"]),
        &Value::table([("check-alive-timeout", Value::Integer(8000))]),
        "the core key stays and the removed ones are dropped"
    );
    let found = warnings(&document);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(
        found[0],
        "config.kdl:2:5: `window-management.focus-mode` is a removed key, and this line does nothing: `focus-mode` is the \
         bundled `window-state` plugin's setting now: write `window-state { focus-mode \"hover\" }` at the top level; then \
         delete this line",
        "{found:?}"
    );
    assert_eq!(
        found[1],
        "config.kdl:4:5: `window-management.attach-modal-dialogs` is a removed key, and this line does nothing: it never had \
         an effect, and no plugin reads it; then delete this line",
        "{found:?}"
    );
}

#[test]
fn a_leaf_with_a_boolean_is_a_plugin_section_that_sets_enabled() {
    let document = document("overview false\nfirefox-rules true\ndwindle {\n    enabled false\n}\n");
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "overview"]),
        &Value::table([("enabled", Value::Bool(false))])
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "firefox-rules"]),
        &Value::table([("enabled", Value::Bool(true))])
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "dwindle"]),
        value_at(&document.value, &["plugin-sections", "overview"]),
        "`overview false` is `overview {{ enabled false }}`"
    );
    let names: Vec<(&str, Option<bool>)> = document
        .plugins
        .iter()
        .map(|section| (section.name.as_str(), section.enabled))
        .collect();
    assert_eq!(
        names,
        vec![
            ("overview", Some(false)),
            ("firefox-rules", Some(true)),
            ("dwindle", Some(false))
        ],
        "in the order the sections were first written"
    );
}

#[test]
fn a_reserved_key_that_is_not_what_it_has_to_be_is_an_error_with_its_place_and_no_document() {
    let document = document("p {\n    enabled \"yes\"\n    path \"\"\n}\nq 3\ncursor {\n    size 24\n}\n");
    assert!(document.config.is_none());
    assert_eq!(
        errors(&document),
        vec![
            "config.kdl:2:13: expected true or false, not \"yes\"",
            "config.kdl:3:10: `path` must be a non-empty string",
            "config.kdl:5:3: expected true or false, not 3",
        ]
    );
}

#[test]
fn a_name_one_typing_mistake_from_a_core_section_is_a_warning_with_a_suggestion_and_is_kept() {
    let document = document("cursr {\n    size 24\n}\n");
    assert_eq!(
        warnings(&document),
        vec!["config.kdl:1:1: `cursr` is no core section and no bundled plugin has that name; did you mean `cursor`?"]
    );
    assert!(document.accepted().is_some());
    assert!(
        value_at(&document.value, &["plugin-sections"])
            .as_table()
            .expect("a table")
            .contains_key("cursr")
    );
}

#[test]
fn any_other_section_may_be_an_installed_plugin_and_is_accepted_without_a_warning() {
    let document = document("unheard-of {\n    x 1\n}\nfocus-dim false\n");
    assert_eq!(warnings(&document), Vec::<String>::new());
    assert!(document.accepted().is_some());
}

#[test]
fn plugins_is_not_a_section() {
    let document = document("plugins {\n    stock\n}\n");
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:1:1: `plugins` is not a section"),
        "{found:?}"
    );
}

#[test]
fn plugin_sections_are_stored_and_come_back_from_the_last_good_store() {
    let document = document(
        "mine {\n    rule \"a\" {\n        x 1\n    }\n    isolate false\n}\noverview false\ncursor {\n    size 30\n}\n",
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
    assert_eq!(
        value_at(back.document(), &["plugin-sections", "overview", "enabled"]),
        &Value::Bool(false)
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
fn the_dx_example_is_accepted() {
    // The first example of PluginDX.md: core sections, a bundled plugin turned off, and plugins with settings.
    let text = "include \"colours.kdl\" optional=true\n\
input {\n    keyboard {\n        delay 250               // ms before a held key repeats\n        repeat-interval 33\n    }\n    touchpad {\n        tap-to-click true\n        natural-scroll true\n    }\n}\n\
input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n    source \"us\" {\n        type \"xkb\"\n    }\n}\n\
output \"DP-2\" {\n    mode \"2560x1440@144\"\n    position x=0 y=0\n}\n\
overview false\n\
focus-dim {\n    opacity 0.8\n}\n\
dwindle {\n    ratio 0.55\n}\n\
include \"conf.d/*.kdl\"\n";
    let document = document(text);
    assert!(document.accepted().is_some(), "{:#?}", document.messages());
}

// --- The approved sample ------------------------------------------------------------------------------------------------

/// Kieran's approved `config.kdl`: two files, an include of a drop-in directory, an optional include that is missing, core
/// sections, and plugin sections. It is read exactly as written.
fn approved() -> Home {
    let home = Home::new();
    home.write("config.kdl", include_str!("fixtures/approved/config.kdl"));
    home.write(
        "conf.d/90-laptop.kdl",
        include_str!("fixtures/approved/conf.d/90-laptop.kdl"),
    );
    home
}

#[test]
fn the_approved_sample_is_accepted_and_merges_the_drop_in_into_the_output() {
    let document = approved().read();
    assert!(document.accepted().is_some(), "{:#?}", document.messages());
    assert_eq!(
        warnings(&document),
        vec!["config.kdl:2:1: the optional file `local.kdl` does not exist, so nothing is included"],
        "the one thing to say is that the optional include is missing"
    );
    let config = document.accepted().expect("accepted");
    let outputs = &config.output.as_ref().expect("outputs").output;
    let dp2 = &outputs["DP-2"];
    assert_eq!(dp2.mode.as_deref(), Some("2560x1440@144"));
    assert_eq!(dp2.scale, Some(1.25), "the drop-in's scale");
    assert_eq!(
        dp2.position.as_ref().map(|position| (position.x, position.y)),
        Some((Some(0), Some(0)))
    );
    assert_eq!(outputs["eDP-1"].scale, Some(1.5));
    assert_eq!(
        value_at(config.document(), &["input", "keyboard", "delay"]),
        &Value::Integer(250)
    );
    assert_eq!(
        value_at(config.document(), &["input", "keyboard", "repeat-interval"]),
        &Value::Integer(33)
    );
    assert_eq!(
        value_at(config.document(), &["input", "touchpad", "tap-to-click"]),
        &Value::Bool(true)
    );
    assert_eq!(
        value_at(config.document(), &["window-management", "check-alive-timeout"]),
        &Value::Integer(8000)
    );
}

#[test]
fn the_approved_sample_has_four_plugin_sections_and_the_load_keys_are_typed() {
    let document = approved().read();
    let plugins: Vec<_> = document
        .plugins
        .iter()
        .map(|section| (section.name.as_str(), section.enabled, section.path.as_deref()))
        .collect();
    assert_eq!(
        plugins,
        vec![
            ("myplugin", None, Some("~/.local/lib/gnoblin/myplugin.so")),
            ("overview", Some(false), None),
            ("dwindle", None, None),
            ("firefox-rules", Some(true), None),
        ]
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "overview"]),
        &Value::table([("enabled", Value::Bool(false))])
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "dwindle", "ratio"]),
        &Value::Float(0.6)
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "firefox-rules"]),
        &Value::table([("enabled", Value::Bool(true))])
    );
    assert_eq!(
        value_at(&document.value, &["plugin-sections", "myplugin", "path"]),
        &Value::string("~/.local/lib/gnoblin/myplugin.so")
    );
}

#[test]
fn the_approved_sample_with_an_empty_drop_in_directory_is_the_main_file_alone() {
    let home = Home::new();
    home.write("config.kdl", include_str!("fixtures/approved/config.kdl"));
    fs::create_dir_all(home.dir.path().join("conf.d")).expect("an empty conf.d");
    let document = home.read();
    assert!(document.accepted().is_some(), "{:#?}", document.messages());
    let config = document.accepted().expect("accepted");
    assert_eq!(
        config.output.as_ref().expect("outputs").output["DP-2"].scale,
        None,
        "no drop-in, no scale"
    );
    assert_eq!(warnings(&document).len(), 1, "{:?}", warnings(&document));
}

#[test]
fn salvage_keeps_the_sections_that_validate_when_one_does_not() {
    let document = document("cursor {\n    size 24\n}\ncompositor {\n    renderer \"bright\"\n}\n");
    assert!(document.config.as_ref().is_some_and(Result::is_err));
    let salvaged = document.salvage().expect("nothing blocked the lowering");
    assert_eq!(salvaged.config.cursor.as_ref().and_then(|cursor| cursor.size), Some(24));
    assert!(salvaged.config.compositor.is_none());
    let report = salvaged.report.expect("what was dropped is reported");
    assert_eq!(report.problems().len(), 1);
    assert!(
        document
            .describe(&report.problems()[0])
            .starts_with("config.kdl:5:14: compositor.renderer")
    );
}

// --- agy phase 1 review: booleans, collections, merging, startup readers -----------------------------------------------

#[test]
fn a_bare_or_hash_true_is_accepted_where_the_schema_wants_a_boolean_and_a_quoted_one_is_refused() {
    for written in ["true", "#true"] {
        let document = document(&format!("compositor {{\n    debug {written}\n}}\n"));
        assert_eq!(
            value_at(&document.value, &["compositor", "debug"]),
            &Value::Bool(true),
            "{written}"
        );
        assert!(document.accepted().is_some(), "{written}: {:?}", document.messages());
    }
    let refused = document("compositor {\n    debug \"true\"\n}\n");
    assert_eq!(
        errors(&refused),
        vec!["config.kdl:2:11: compositor.debug: expected true or false; \"true\" in quotes is a string, write true"]
    );
}

#[test]
fn a_plugins_bare_words_are_booleans_to_be_and_quoted_ones_stay_strings() {
    let document =
        document("my-plugin {\n    smart-split true\n    hash #true\n    quoted \"true\"\n    enabled true\n}\n");
    let section = ["plugin-sections", "my-plugin"];
    for (key, expect) in [
        ("smart-split", Value::Bool(true)),
        ("hash", Value::Bool(true)),
        ("quoted", Value::string("true")),
        ("enabled", Value::Bool(true)),
    ] {
        let mut path = section.to_vec();
        path.push(key);
        assert_eq!(value_at(&document.value, &path), &expect, "{key}");
    }
}

#[test]
fn a_bare_word_is_refused_where_a_string_is_expected_as_a_hash_one_is() {
    for written in ["true", "#true", "#false"] {
        let refused = document(&format!("cursor {{\n    theme {written}\n}}\n"));
        assert!(
            !errors(&refused).is_empty() && refused.accepted().is_none(),
            "{written}: {:?}",
            refused.messages()
        );
    }
    let quoted = document("cursor {\n    theme \"true\"\n}\n");
    assert_eq!(value_at(&quoted.value, &["cursor", "theme"]), &Value::string("true"));
    assert_eq!(errors(&quoted), Vec::<String>::new());
}

#[test]
fn a_plugin_section_keeps_a_bare_word_as_a_boolean_like_a_hash_one() {
    let document = document(
        "my-plugin {\n    bare true\n    hash #true\n    quoted \"true\"\n}\nother-plugin {\n    bare false\n}\n",
    );
    for (path, expect) in [
        (["plugin-sections", "my-plugin", "bare"], Value::Bool(true)),
        (["plugin-sections", "my-plugin", "hash"], Value::Bool(true)),
        (["plugin-sections", "my-plugin", "quoted"], Value::string("true")),
        (["plugin-sections", "other-plugin", "bare"], Value::Bool(false)),
    ] {
        assert_eq!(value_at(&document.value, &path), &expect, "{path:?}");
    }
}

#[test]
fn a_syntax_error_leaves_the_loaded_files_with_their_errors() {
    let document = document("cursor {\n");
    assert!(document.loaded.has_errors(), "the document keeps what the load found");
    assert!(document.config.is_none());
    assert!(document.plugins.is_empty());
    assert!(document.salvage().is_none());
}

#[test]
fn pad_buttons_are_numbered_and_each_numbered_node_is_its_own_button() {
    let config = config(
        "input {\n    tablet \"056a:0301\" {\n        pad-button 1 {\n            action \"help\"\n        }\n        pad-button 2 {\n            action \"none\"\n        }\n    }\n}\n",
    );
    let buttons = value_at(config.document(), &["input", "tablets", "056a:0301", "pad-buttons"])
        .as_list()
        .expect("a list of buttons");
    assert_eq!(buttons.len(), 2, "{buttons:?}");
    let numbers: Vec<Option<&Value>> = buttons
        .iter()
        .map(|button| button.as_table().and_then(|table| table.get("button")))
        .collect();
    assert_eq!(numbers, vec![Some(&Value::Integer(1)), Some(&Value::Integer(2))]);
}

#[test]
fn a_list_or_a_table_setting_that_takes_inherit_reads_the_word_not_a_list_of_it() {
    let config = config(
        "input {\n    keyboard {\n        xkb-options inherit\n    }\n    tablet \"056a:0301\" {\n        area inherit\n        pad-buttons inherit\n    }\n}\n",
    );
    for path in [
        &["input", "keyboard", "xkb-options"][..],
        &["input", "tablets", "056a:0301", "area"][..],
        &["input", "tablets", "056a:0301", "pad-buttons"][..],
    ] {
        assert_eq!(value_at(config.document(), path), &Value::string("inherit"), "{path:?}");
    }
    // A real list is still a list.
    let listed = document("input {\n    keyboard {\n        xkb-options \"ctrl:nocaps\"\n    }\n}\n");
    assert_eq!(
        value_at(&listed.value, &["input", "keyboard", "xkb-options"]),
        &Value::List(vec![Value::string("ctrl:nocaps")])
    );
}

#[test]
fn a_singular_node_that_ends_in_s_feeds_its_plural_collection() {
    let config =
        config("input {\n    stylus \"default-056a:0301\" {\n        eraser-button-mode \"button\"\n    }\n}\n");
    assert_eq!(
        value_at(
            config.document(),
            &["input", "styluses", "default-056a:0301", "eraser-button-mode"]
        ),
        &Value::string("button")
    );
}

#[test]
fn an_output_written_as_a_block_entry_in_one_file_and_as_a_keyed_node_in_another_is_one_output() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "output {\n    DP-1 {\n        scale 2\n    }\n}\ninclude \"more.kdl\"\ninput-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n}\n",
    );
    home.write(
        "more.kdl",
        "output \"DP-1\" {\n    position x=1 y=2\n}\ninput-sources {\n    sources {\n        source \"gb\" {\n            type \"xkb\"\n        }\n    }\n}\n",
    );
    let document = home.read();
    assert!(document.accepted().is_some(), "{:?}", document.messages());
    let config = document.accepted().expect("accepted");
    let output = &config.output.as_ref().expect("outputs").output["DP-1"];
    assert_eq!(output.scale, Some(2.0));
    assert!(output.position.is_some(), "the keyed node added to the block entry");
    let sources = config
        .input_sources
        .as_ref()
        .expect("input sources")
        .sources
        .as_ref()
        .expect("sources");
    assert_eq!(sources.len(), 1, "one source, not two");
}

#[test]
fn the_later_file_wins_whichever_form_each_file_wrote_an_output_in() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "output {\n    eDP-1 {\n        scale 1\n    }\n}\noutput \"DP-1\" {\n    scale 2\n}\ninclude \"later.kdl\"\n",
    );
    home.write("later.kdl", "output {\n    DP-1 {\n        scale 1.5\n    }\n}\n");
    let document = home.read();
    let config = document
        .accepted()
        .unwrap_or_else(|| panic!("{:?}", document.messages()));
    let outputs = &config.output.as_ref().expect("outputs").output;
    assert_eq!(outputs["DP-1"].scale, Some(1.5), "the included file is later");
    assert_eq!(outputs["eDP-1"].scale, Some(1.0));

    // And the other way round: the block first, the keyed node in the later file.
    home.write(
        "config.kdl",
        "output {\n    DP-1 {\n        scale 2\n    }\n}\ninclude \"later.kdl\"\n",
    );
    home.write("later.kdl", "output \"DP-1\" {\n    scale 1.5\n}\n");
    let document = home.read();
    let config = document
        .accepted()
        .unwrap_or_else(|| panic!("{:?}", document.messages()));
    assert_eq!(config.output.as_ref().expect("outputs").output["DP-1"].scale, Some(1.5));
}

#[test]
fn a_problem_in_a_list_entry_merged_across_files_names_the_file_that_wrote_the_value() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "input-sources {\n    source \"gb\" {\n        type \"xkb\"\n    }\n}\ninclude \"more.kdl\"\n",
    );
    home.write(
        "more.kdl",
        "input-sources {\n    sources {\n        source \"gb\" {\n            type \"nonsense\"\n        }\n    }\n}\n",
    );
    let document = home.read();
    let found = errors(&document);
    assert_eq!(found.len(), 1, "{:?}", document.messages());
    assert!(found[0].starts_with("more.kdl:4:18: "), "{found:?}");
}

#[test]
fn a_list_written_more_than_once_in_a_plugin_free_section_is_an_error_not_a_dropped_value() {
    let document = document(
        "input {\n    keyboard {\n        xkb-options \"a\"\n        xkb-options \"b\" {\n            x 1\n        }\n    }\n}\n",
    );
    let found = errors(&document);
    assert!(
        found
            .iter()
            .any(|line| line.contains("`xkb-options` is written more than once")),
        "{found:?}"
    );
}

#[test]
fn plugin_sections_is_never_the_suggestion_for_a_misspelt_section() {
    let document = document("plugin-sectons {\n    x 1\n}\n");
    assert_eq!(warnings(&document), Vec::<String>::new(), "{:?}", document.messages());
}

#[test]
fn a_shorthand_and_a_keyed_block_of_one_plugin_name_report_the_key_and_not_a_property_clash() {
    let document = document("my-plugin true\nmy-plugin \"k\" {\n    x 1\n}\n");
    let found = errors(&document);
    assert!(
        found.iter().all(|line| !line.contains("as a property and as a child")),
        "{found:?}"
    );
    assert!(found.iter().any(|line| line.contains("takes no key")), "{found:?}");
}

#[test]
fn an_argument_after_an_outputs_key_is_an_error_in_either_order_and_never_the_key() {
    let block = "output {\n    DP-1 {\n        scale 3\n    }\n}\n";
    let keyed = "output \"DP-1\" \"extra\" {\n    scale 2\n}\n";
    for (first, second, place) in [(block, keyed, "b.kdl:1:15"), (keyed, block, "config.kdl:1:15")] {
        let document = files(&[
            ("config.kdl", &format!("{first}include \"b.kdl\"\n")),
            ("b.kdl", second),
        ]);
        assert_eq!(
            errors(&document),
            vec![format!(
                "{place}: a block takes one argument at most, its key; write the rest as children"
            )],
            "{first}{second}"
        );
        assert!(document.accepted().is_none(), "no output keyed \"extra\"");
    }
}

#[test]
fn a_collection_written_with_properties_is_an_error_not_an_empty_collection() {
    // `output` is the core collection left: touchpad gestures and workspaces are plugin blocks now.
    let document = document("output x=1\n");
    assert_eq!(
        errors(&document),
        vec![
            "config.kdl:1:8: properties are not allowed on `output`: its entries go in a block, as in `output { … }`"
                .to_owned()
        ]
    );
    assert!(document.accepted().is_none());
}

#[test]
fn a_core_section_has_no_true_or_false_shorthand() {
    // `output false` is no switch: alone or beside the block, it would be an output keyed "false" or "enabled".
    for text in [
        "output false\n",
        "output {\n    DP-1 {\n        scale 2\n    }\n}\noutput false\n",
        "output false\noutput {\n    DP-1 {\n        scale 2\n    }\n}\n",
    ] {
        let document = document(text);
        let found = errors(&document);
        assert!(
            found
                .iter()
                .any(|line| line
                    .ends_with("the key of an entry of `output` is a string or a whole number, not a boolean")),
            "{text}: {found:?}"
        );
        assert!(document.accepted().is_none(), "{text}");
    }
    // `keyring false` after the block is a later leaf, which replaces the block: the value false where the section's table
    // belongs, not `enabled false`.
    let document = document("keyring {\n}\nkeyring false\n");
    assert!(document.accepted().is_none(), "{:?}", document.messages());
    let found = errors(&document);
    assert!(found.iter().any(|line| line.starts_with("config.kdl:3:")), "{found:?}");
    // Before it, the block replaces it whole and the keyring keeps its default.
    let config = config("keyring false\nkeyring {\n}\n");
    assert_eq!(config.keyring.and_then(|keyring| keyring.enabled), None);
}

#[test]
fn a_value_that_is_no_key_is_refused_as_the_key_of_an_entry() {
    for (text, place, kind) in [
        ("output {\n    DP-1 #null\n}\n", "config.kdl:2:10", "`#null`"),
        (
            "output 1.5 {\n    scale 2\n}\n",
            "config.kdl:1:8",
            "a number with a fraction",
        ),
        ("output true {\n    scale 2\n}\n", "config.kdl:1:8", "a boolean"),
    ] {
        let document = document(text);
        let field = "output";
        assert_eq!(
            errors(&document),
            vec![format!(
                "{place}: the key of an entry of `{field}` is a string or a whole number, not {kind}"
            )],
            "{text}"
        );
    }
}

#[test]
fn a_table_entry_named_in_its_block_takes_no_second_key() {
    let document = document("output {\n    DP-1 \"x\" {\n        scale 2\n    }\n}\n");
    assert_eq!(
        errors(&document),
        vec!["config.kdl:2:10: `DP-1` and \"x\" both name this entry of `output`; write one"]
    );
    // The collection's own name, or its singular, has its key as the argument.
    let config = config("output {\n    output \"DP-1\" {\n        scale 2\n    }\n}\n");
    assert_eq!(config.output.expect("outputs").output["DP-1"].scale, Some(2.0));
}

#[test]
fn a_table_entry_with_a_second_key_is_an_error_before_a_later_file_can_merge_into_it() {
    let named = "output {\n    DP-1 \"DP-2\" {\n        scale 2\n    }\n}\n";
    let keyed = "output \"DP-2\" {\n}\n";
    for (first, second, place) in [(named, keyed, "config.kdl:2:10"), (keyed, named, "b.kdl:2:10")] {
        let document = files(&[
            ("config.kdl", &format!("{first}include \"b.kdl\"\n")),
            ("b.kdl", second),
        ]);
        assert_eq!(
            errors(&document),
            vec![format!(
                "{place}: `DP-1` and \"DP-2\" both name this entry of `output`; write one"
            )],
            "{first}{second}"
        );
        assert!(document.accepted().is_none(), "DP-2 never takes DP-1's scale");
    }
}

// --- The configuration a process reads before the compositor has accepted anything ------------------------------------

mod startup {
    use std::ffi::OsString;
    use std::fs;

    use gnoblin_config::kdl::startup_document;
    use gnoblin_config::logging_in;
    use gnoblin_config::{Environment, Store};

    /// An environment whose configuration directory is `<root>/config`, with no plugins anywhere else.
    fn environment(root: &std::path::Path) -> Environment {
        Environment {
            home: Some(root.join("home")),
            xdg_config_home: Some(root.join("config")),
            xdg_data_dirs: Some(OsString::from(root.join("share"))),
            ..Environment::default()
        }
    }

    #[test]
    fn a_new_config_kdl_is_read_on_the_first_login_with_no_last_accepted_document() {
        let root = tempfile::tempdir().expect("a directory");
        fs::create_dir_all(root.path().join("config/gnoblin")).expect("the directory");
        fs::write(
            root.path().join("config/gnoblin/config.kdl"),
            "logging {\n    level \"debug\"\n}\n",
        )
        .expect("the file");
        let store = Store::new(&root.path().join("state"));
        let config = startup_document(Some(&store), &environment(root.path()))
            .expect("readable")
            .expect("a document");
        assert!(config.logging.is_some(), "the section of the file is the document");
        assert!(logging_in(Some(&store), &environment(root.path())).is_ok());
        assert!(
            startup_document(None, &environment(root.path()))
                .expect("readable")
                .is_some(),
            "no state directory is no reason to ignore the file"
        );
    }

    #[test]
    fn a_tilde_include_is_read_from_the_home_of_the_environment_not_of_the_process() {
        let root = tempfile::tempdir().expect("a directory");
        fs::create_dir_all(root.path().join("config/gnoblin")).expect("the directory");
        fs::create_dir_all(root.path().join("home")).expect("the home");
        fs::write(
            root.path().join("config/gnoblin/config.kdl"),
            "include \"~/extra.kdl\"\n",
        )
        .expect("the file");
        fs::write(
            root.path().join("home/extra.kdl"),
            "logging {\n    level \"debug\"\n}\n",
        )
        .expect("the include");
        let config = startup_document(None, &environment(root.path()))
            .expect("readable")
            .expect("a document");
        assert!(
            config.logging.is_some(),
            "the include under the environment's home was read"
        );
    }

    #[test]
    fn a_config_kdl_that_cannot_be_read_starts_from_the_document_kept_for_it_and_from_no_other() {
        let root = tempfile::tempdir().expect("a directory");
        let store = Store::new(&root.path().join("state"));
        let file = root.path().join("config/gnoblin/config.kdl");
        fs::create_dir_all(file.parent().expect("a parent")).expect("the directory");
        // A document kept for another source (a file that is not config.kdl) is no document of this session's.
        let other = root.path().join("config/gnoblin/other.kdl");
        let foreign = gnoblin_config::Config::from_json_bytes(br#"{"keyring":{"enabled":false}}"#).expect("a document");
        store.save(&other, &foreign).expect("kept for another source");
        // `config.kdl` cannot be read at all and was never accepted: with nothing kept for it there is no document, and no error.
        fs::write(&file, "cursor {\n").expect("the file");
        let environment = environment(root.path());
        assert_eq!(startup_document(Some(&store), &environment), Ok(None));
        assert_eq!(
            gnoblin_config::keyring::keyring_enabled_in(Some(&store), &environment),
            Ok(None)
        );
        assert!(logging_in(Some(&store), &environment).is_ok());

        // A document kept for the file itself stands for it, as the compositor's does, for every process that reads the document
        // before the compositor accepts one.
        let own = gnoblin_config::Config::from_json_bytes(br#"{"keyring":{"enabled":true}}"#).expect("a document");
        store.save(&file, &own).expect("kept for the file");
        assert_eq!(startup_document(Some(&store), &environment), Ok(Some(own)));
        assert_eq!(
            gnoblin_config::keyring::keyring_enabled_in(Some(&store), &environment),
            Ok(Some(true))
        );
        assert!(matches!(
            gnoblin_config::notifications::notification_server_in(Some(&store), &environment),
            Ok(Some(_))
        ));
        assert!(logging_in(Some(&store), &environment).is_ok());
    }
}
