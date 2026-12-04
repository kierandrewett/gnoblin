//! Finding a plugin's file: the block's `path`, then the user's, the installed and the bundled directories, first match wins.

use std::fs;
use std::path::PathBuf;

use gnoblin_plugin_lookup::{Environment, LookupError, Source, file_names, find};

/// A home with the four kinds of plugin directory under it.
struct Home {
    root: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().expect("a temporary directory"),
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn file(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directories");
        fs::write(&path, "plugin").expect("the file");
        path
    }

    fn environment(&self) -> Environment {
        Environment {
            home: Some(self.path("home")),
            xdg_config_home: Some(self.path("config")),
            xdg_data_home: Some(self.path("data")),
            xdg_data_dirs: Some(self.path("share").into_os_string()),
            working_dir: Some(self.path("work")),
            core_libdir: Some(self.path("lib")),
            config: None,
        }
    }
}

fn source_of(environment: &Environment, name: &str) -> (Source, PathBuf) {
    let found = find(environment, name, None).expect("the plugin is found");
    (found.source, found.path)
}

#[test]
fn a_bundled_plugin_is_found_under_the_cores_directory_by_cargos_name() {
    let home = Home::new();
    let file = home.file("lib/gnoblin/plugins/libwindow_menu.so");
    assert_eq!(source_of(&home.environment(), "window-menu"), (Source::Bundled, file));
}

#[test]
fn a_user_plugin_replaces_an_installed_one_which_replaces_a_bundled_one() {
    let home = Home::new();
    let bundled = home.file("lib/gnoblin/plugins/libworkspaces.so");
    let system = home.file("share/gnoblin/plugins/workspaces.so");
    let environment = home.environment();
    let found = find(&environment, "workspaces", None).expect("found");
    assert_eq!((found.source, found.path), (Source::Installed, system.clone()));
    assert_eq!(found.replaces, vec![bundled.clone()]);

    let user = home.file("config/gnoblin/plugins/libworkspaces.so");
    let found = find(&environment, "workspaces", None).expect("found");
    assert_eq!((found.source, found.path), (Source::User, user));
    assert_eq!(found.replaces, vec![system, bundled]);
}

#[test]
fn a_path_wins_over_every_directory_and_is_expanded_and_resolved() {
    let home = Home::new();
    home.file("lib/gnoblin/plugins/libtiler.so");
    let mine = home.file("home/dev/tiler/target/debug/libtiler.so");
    let environment = home.environment();
    let found = find(&environment, "tiler", Some("~/dev/tiler/target/debug/libtiler.so")).expect("found");
    assert_eq!((found.source, found.path), (Source::Path, mine));

    let relative = home.file("work/build/libtiler.so");
    let found = find(&environment, "tiler", Some("./build/libtiler.so")).expect("found");
    assert_eq!(found.path, relative);
}

#[test]
fn a_path_that_names_nothing_is_an_error_that_says_what_it_resolved_to() {
    let home = Home::new();
    home.file("lib/gnoblin/plugins/libtiler.so");
    let error = find(&home.environment(), "tiler", Some("~/missing.so")).expect_err("no such file");
    assert!(matches!(error, LookupError::PathMissing { .. }), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("the plugin tiler"), "{text}");
    assert!(
        text.contains(&home.path("home/missing.so").display().to_string()),
        "{text}"
    );
}

#[test]
fn a_plugin_nowhere_names_every_directory_searched_and_how_to_turn_it_off() {
    let home = Home::new();
    let error = find(&home.environment(), "focus-dim", None).expect_err("not installed");
    let LookupError::NotFound { searched, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        searched,
        &vec![
            home.path("config/gnoblin/plugins"),
            home.path("data/gnoblin/plugins"),
            home.path("share/gnoblin/plugins"),
            home.path("lib/gnoblin/plugins"),
        ]
    );
    let text = error.to_string();
    assert!(text.contains("libfocus_dim.so or focus-dim.so"), "{text}");
    assert!(text.contains("`focus-dim false`"), "{text}");
}

#[test]
fn two_names_of_one_plugin_in_one_directory_are_an_error_naming_both() {
    let home = Home::new();
    let one = home.file("lib/gnoblin/plugins/libwindow_menu.so");
    let two = home.file("lib/gnoblin/plugins/window-menu.so");
    let error = find(&home.environment(), "window-menu", None).expect_err("ambiguous");
    let LookupError::Ambiguous { files, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(files, &vec![one, two]);
}

#[test]
fn dashes_and_underscores_are_one_and_the_names_are_not_repeated() {
    assert_eq!(
        file_names("window-menu"),
        vec![
            "libwindow_menu.so",
            "window-menu.so",
            "window_menu.so",
            "libwindow-menu.so"
        ]
    );
    assert_eq!(file_names("launcher"), vec!["liblauncher.so", "launcher.so"]);
}
