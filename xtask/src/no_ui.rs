//! `cargo xtask no-ui`: Gnoblin draws no UI.
//!
//! A titlebar, a menu, a toast, a dialog or a lock screen is drawn by a bundled plugin with its own UI library, and the
//! plugin hands the compositor pixels (the tree's `buffer` class). The compositor, the libraries and the SDKs carry no
//! painter and no widget. Three rules keep it that way:
//!
//! - **ui-library**: no package outside `plugins/<name>` (and the developer kit `crates/gnoblin-devkit`) declares a
//!   dependency of any kind on a UI, text-layout or 2D-raster library ([`UI_LIBRARIES`]). `resvg` and `png` are not on
//!   the list: the cursor theme and the capture need them, and neither lays out text or draws a widget.
//! - **ui-class**: no class of the core, std, services or tree schema is named after something a UI library draws
//!   ([`UI_WORDS`], matched against the `_`-separated words of the name), so no API asks Gnoblin to paint.
//! - **shell-name**: no package outside `crates/protocols` and `crates/compat` has the word `shell` in its name. There
//!   is no shell; those two directories name the Wayland and GNOME protocols they implement (`xdg-shell`,
//!   `gnome-shell-introspect`).

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use crate::metadata::{self, Graph};

/// Libraries that draw widgets, lay out text or rasterise 2D vectors. A name matches when it equals an entry or starts
/// with the entry and a `-` or `_` (`iced_widget`, `egui-wgpu`, `gtk4`), so a family is one entry.
pub const UI_LIBRARIES: &[&str] = &[
    "egui",
    "eframe",
    "epaint",
    "iced",
    "slint",
    "gtk",
    "gtk4",
    "relm4",
    "cosmic-text",
    "fontdue",
    "ab_glyph",
    "rusttype",
    "femtovg",
    "parley",
    "swash",
    "glyphon",
    "skrifa",
    "tiny-skia",
    "vello",
    "druid",
    "xilem",
    "makepad",
    "fltk",
    "imgui",
];

/// Words of a schema class name that mean the class is drawn UI.
pub const UI_WORDS: &[&str] = &[
    "canvas", "paint", "painter", "widget", "widgets", "menu", "menus", "toast", "toasts", "label", "button", "text",
    "font", "glyph", "titlebar", "icon", "entry",
];

/// The schema directories whose classes are Gnoblin's API.
const SCHEMA_DIRECTORIES: &[&str] = &[
    "crates/gnoblin-core-abi/schema",
    "crates/gnoblin-std-abi/schema",
    "crates/gnoblin-services-abi/schema",
    "crates/gnoblin-schema/schema",
];

pub fn run() -> ExitCode {
    let root = match Path::new(".").canonicalize() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("[no-ui] cannot resolve the workspace directory: {error}");
            return ExitCode::from(2);
        }
    };
    let graph = match metadata::load(&root) {
        Ok(graph) => graph,
        Err(error) => {
            eprintln!("[no-ui] {error}");
            return ExitCode::from(2);
        }
    };
    let mut violations = check_packages(&graph, &root);
    let mut classes = 0;
    for directory in SCHEMA_DIRECTORIES {
        match schema_classes(&root.join(directory)) {
            Ok(found) => {
                classes += found.len();
                violations.extend(check_classes(&found));
            }
            Err(error) => {
                eprintln!("[no-ui] {error}");
                return ExitCode::from(2);
            }
        }
    }
    if violations.is_empty() {
        println!(
            "[no-ui] {} packages and {classes} schema classes checked: no UI outside plugins/",
            graph.packages.len()
        );
        return ExitCode::SUCCESS;
    }
    for violation in &violations {
        println!("[no-ui] {violation}");
    }
    eprintln!("[no-ui] {} violation(s): Gnoblin draws no UI", violations.len());
    ExitCode::FAILURE
}

/// Whether `dependency` is a UI library or a member of one's family.
pub fn is_ui_library(dependency: &str) -> bool {
    UI_LIBRARIES.iter().any(|library| {
        dependency
            .strip_prefix(library)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_']))
    })
}

/// The manifest's path below `root` as plain components, or `None` when the package names no manifest or one outside
/// the workspace.
fn location(manifest: Option<&str>, root: &Path) -> Option<Vec<String>> {
    let relative = Path::new(manifest?).strip_prefix(root).ok()?;
    relative
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str().map(str::to_owned),
            _ => None,
        })
        .collect()
}

/// Where a UI library may be used: a bundled plugin, `plugins/<name>/Cargo.toml`, or the developer kit.
fn may_draw(location: Option<&[String]>) -> bool {
    match location {
        Some([plugins, _, manifest]) if plugins == "plugins" && manifest == "Cargo.toml" => true,
        Some([crates, devkit, ..]) => crates == "crates" && devkit == "gnoblin-devkit",
        _ => false,
    }
}

/// Where a package may carry `shell` in its name: an implementation of a protocol named after one.
fn may_say_shell(location: Option<&[String]>) -> bool {
    matches!(location, Some([crates, group, ..]) if crates == "crates" && (group == "protocols" || group == "compat"))
}

/// The ui-library and shell-name violations of the workspace packages. Paths are read relative to `root`.
pub fn check_packages(graph: &Graph, root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    for package in &graph.packages {
        let place = location(package.manifest_path.as_deref(), root);
        if !may_draw(place.as_deref()) {
            for dep in package.deps.iter().filter(|dep| is_ui_library(&dep.name)) {
                violations.push(format!(
                    "[ui-library] `{}` has a {} dependency on `{}`: only a bundled plugin (plugins/<name>) draws UI",
                    package.name,
                    dep.kind.as_str(),
                    dep.name
                ));
            }
        }
        let says_shell = package.name.split(['-', '_']).any(|word| word == "shell");
        if says_shell && !may_say_shell(place.as_deref()) {
            violations.push(format!(
                "[shell-name] `{}` is named after a shell: Gnoblin has none (only crates/protocols and crates/compat \
                 may name a protocol that says shell)",
                package.name
            ));
        }
    }
    violations
}

/// One class a schema file declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaClass {
    pub file: PathBuf,
    pub name: String,
}

/// Every `[[object]]` of the `.toml` files under `directory`, skipping the `lock` directories.
pub fn schema_classes(directory: &Path) -> Result<Vec<SchemaClass>, String> {
    let mut classes = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(next) = pending.pop() {
        let entries = fs::read_dir(&next).map_err(|error| format!("cannot read `{}`: {error}", next.display()))?;
        for entry in entries {
            let path = entry
                .map_err(|error| format!("cannot read `{}`: {error}", next.display()))?
                .path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name != "lock") {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "toml") {
                classes.extend(classes_of(&path)?);
            }
        }
    }
    classes.sort_by(|left, right| (&left.file, &left.name).cmp(&(&right.file, &right.name)));
    Ok(classes)
}

fn classes_of(path: &Path) -> Result<Vec<SchemaClass>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let document: toml::Table =
        toml::from_str(&text).map_err(|error| format!("`{}` is not valid TOML: {error}", path.display()))?;
    let Some(objects) = document.get("object").and_then(toml::Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(objects
        .iter()
        .filter_map(|object| object.get("name").and_then(toml::Value::as_str))
        .map(|name| SchemaClass {
            file: path.to_path_buf(),
            name: name.to_owned(),
        })
        .collect())
}

/// The ui-class violations among `classes`.
pub fn check_classes(classes: &[SchemaClass]) -> Vec<String> {
    classes
        .iter()
        .filter_map(|class| {
            let word = class.name.split('_').find(|word| UI_WORDS.contains(word))?;
            Some(format!(
                "[ui-class] `{}` in {} names drawn UI (`{word}`): a plugin draws it and hands the tree a `buffer`",
                class.name,
                class.file.display()
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{Dep, DepKind, Lints, Package};

    fn package(name: &str, manifest: Option<&str>, deps: &[(&str, DepKind)]) -> Package {
        Package {
            name: name.to_owned(),
            deps: deps
                .iter()
                .map(|(name, kind)| Dep {
                    name: (*name).to_owned(),
                    kind: *kind,
                    features: Vec::new(),
                })
                .collect(),
            is_binary: false,
            lints: Lints::Unread,
            manifest_path: manifest.map(str::to_owned),
        }
    }

    fn check(packages: Vec<Package>) -> Vec<String> {
        check_packages(&Graph { packages }, Path::new("/w"))
    }

    #[test]
    fn a_family_member_is_a_ui_library_and_a_lookalike_is_not() {
        for name in [
            "egui",
            "iced_widget",
            "iced",
            "egui-wgpu",
            "gtk4",
            "tiny-skia",
            "epaint_default_fonts",
        ] {
            assert!(is_ui_library(name), "{name}");
        }
        for name in ["icedb", "resvg", "png", "gtkx", "egui2", "slinter", "gnoblin-render"] {
            assert!(!is_ui_library(name), "{name}");
        }
    }

    #[test]
    fn a_bundled_plugin_may_use_a_ui_library() {
        let found = check(vec![
            package(
                "gnoblin-plugin-launcher",
                Some("/w/plugins/launcher/Cargo.toml"),
                &[("iced_widget", DepKind::Normal)],
            ),
            package(
                "gnoblin-devkit",
                Some("/w/crates/gnoblin-devkit/Cargo.toml"),
                &[("egui", DepKind::Normal)],
            ),
        ]);
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn a_crate_with_a_ui_library_of_any_kind_is_refused() {
        let found = check(vec![
            package(
                "gnoblin-backend",
                Some("/w/crates/gnoblin-backend/Cargo.toml"),
                &[("egui", DepKind::Normal)],
            ),
            package(
                "gnoblin-bin",
                Some("/w/crates/gnoblin-bin/Cargo.toml"),
                &[("iced_core", DepKind::Dev)],
            ),
            package(
                "gnoblin-render",
                Some("/w/crates/gnoblin-render/Cargo.toml"),
                &[("tiny-skia", DepKind::Build)],
            ),
        ]);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found[0].contains("`gnoblin-backend` has a normal dependency on `egui`"),
            "{found:?}"
        );
        assert!(found[1].contains("development dependency on `iced_core`"), "{found:?}");
        assert!(found[2].contains("build dependency on `tiny-skia`"), "{found:?}");
        assert!(found.iter().all(|line| line.starts_with("[ui-library]")), "{found:?}");
    }

    #[test]
    fn only_the_plugin_directory_itself_counts_as_a_plugin() {
        let found = check(vec![
            package(
                "nested",
                Some("/w/plugins/launcher/helper/Cargo.toml"),
                &[("egui", DepKind::Normal)],
            ),
            package(
                "elsewhere",
                Some("/other/plugins/x/Cargo.toml"),
                &[("egui", DepKind::Normal)],
            ),
            package("unknown", None, &[("egui", DepKind::Normal)]),
        ]);
        assert_eq!(found.len(), 3, "{found:?}");
    }

    #[test]
    fn shell_names_are_refused_outside_the_protocol_and_compat_crates() {
        let found = check(vec![
            package("xdg-shell", Some("/w/crates/protocols/xdg-shell/Cargo.toml"), &[]),
            package(
                "gnoblin-compat-dbus-gnome-shell-introspect",
                Some("/w/crates/compat/gnoblin-compat-dbus-gnome-shell-introspect/Cargo.toml"),
                &[],
            ),
            package("gnoblin-shell", Some("/w/crates/gnoblin-shell/Cargo.toml"), &[]),
            package(
                "gnoblin-shellcheck",
                Some("/w/crates/gnoblin-shellcheck/Cargo.toml"),
                &[],
            ),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("[shell-name] `gnoblin-shell`"), "{found:?}");
    }

    fn class(name: &str) -> SchemaClass {
        SchemaClass {
            file: PathBuf::from("tree/x.toml"),
            name: name.to_owned(),
        }
    }

    #[test]
    fn a_class_named_after_drawn_ui_is_refused_by_word() {
        let found = check_classes(&[
            class("canvas"),
            class("window_menu"),
            class("text_entry"),
            class("buffer"),
            class("head_panel_options"),
            class("contextual"),
            class("menubar"),
        ]);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found[0].starts_with("[ui-class] `canvas` in tree/x.toml names drawn UI (`canvas`)"),
            "{found:?}"
        );
        assert!(found[1].contains("`window_menu`"), "{found:?}");
        assert!(found[2].contains("(`text`)"), "{found:?}");
    }

    #[test]
    fn schema_classes_are_read_from_every_file_but_the_locks() {
        let directory = tempfile::tempdir().expect("a directory");
        let tree = directory.path().join("tree");
        let lock = directory.path().join("lock");
        fs::create_dir_all(&tree).expect("tree");
        fs::create_dir_all(&lock).expect("lock");
        fs::write(
            directory.path().join("a.toml"),
            "namespace = \"a\"\n[[object]]\nname = \"one\"\n[[object]]\nname = \"two\"\n",
        )
        .expect("a.toml");
        fs::write(tree.join("b.toml"), "[[object]]\nname = \"canvas\"\n").expect("b.toml");
        fs::write(lock.join("c.toml"), "[[object]]\nname = \"menu\"\n").expect("c.toml");
        fs::write(directory.path().join("notes.txt"), "[[object]]\nname = \"label\"\n").expect("notes");
        let classes = schema_classes(directory.path()).expect("the classes");
        let names: Vec<&str> = classes.iter().map(|class| class.name.as_str()).collect();
        assert_eq!(names, ["one", "two", "canvas"]);
        assert_eq!(check_classes(&classes).len(), 1);
    }
}
