//! Finding a plugin's file: the block's `path`, then the user's, the installed and the bundled directories, first match wins.

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use gnoblin_plugin_lookup::{
    Environment, LookupError, PluginKind, Source, file_names, find, program_command, program_environment,
};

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
            "libwindow-menu.so",
            "window-menu.py",
            "window-menu.js",
            "window-menu.mjs",
            "window-menu.ts",
            "window-menu.mts",
            "window-menu",
            "window_menu.py",
            "window_menu.js",
            "window_menu.mjs",
            "window_menu.ts",
            "window_menu.mts",
            "window_menu",
        ]
    );
    assert_eq!(
        file_names("launcher"),
        vec![
            "liblauncher.so",
            "launcher.so",
            "launcher.py",
            "launcher.js",
            "launcher.mjs",
            "launcher.ts",
            "launcher.mts",
            "launcher"
        ]
    );
}

#[test]
fn a_program_is_found_by_its_extension_and_says_its_kind() {
    let home = Home::new();
    let python = home.file("config/gnoblin/plugins/night_tint.py");
    let node = home.file("config/gnoblin/plugins/tiler.ts");
    let native = home.file("config/gnoblin/plugins/libblur.so");
    let environment = home.environment();
    for (name, path, kind) in [
        ("night-tint", python, PluginKind::Python),
        ("tiler", node, PluginKind::Node),
        ("blur", native, PluginKind::Native),
    ] {
        let found = find(&environment, name, None).expect("the plugin is found");
        assert_eq!((found.path, found.kind), (path, kind), "{name}");
    }
}

#[test]
fn a_directory_is_a_program_only_with_a_project_in_it() {
    let home = Home::new();
    let plain = home.path("config/gnoblin/plugins/notes");
    fs::create_dir_all(&plain).expect("a directory");
    assert!(matches!(
        find(&home.environment(), "notes", None),
        Err(LookupError::NotFound { .. })
    ));
    home.file("config/gnoblin/plugins/notes/package.json");
    let found = find(&home.environment(), "notes", None).expect("a Node project");
    assert_eq!((found.path, found.kind), (plain.clone(), PluginKind::Node));
    home.file("config/gnoblin/plugins/bar/__main__.py");
    let found = find(&home.environment(), "bar", None).expect("a Python package");
    assert_eq!(found.kind, PluginKind::Python);
}

#[test]
fn a_bare_file_is_a_program_only_with_a_shebang_or_an_execute_bit() {
    let home = Home::new();
    let script = home.path("config/gnoblin/plugins/clock");
    fs::create_dir_all(script.parent().expect("a parent")).expect("the directories");
    fs::write(&script, "no shebang here").expect("the file");
    assert!(find(&home.environment(), "clock", None).is_err());
    fs::write(&script, "#!/usr/bin/env bun\nconsole.log(1)\n").expect("the file");
    let found = find(&home.environment(), "clock", None).expect("an executable");
    assert_eq!(found.kind, PluginKind::Executable);
    let command = program_command(&found).expect("a command");
    assert_eq!(
        command.argv,
        vec!["/usr/bin/env".into(), "bun".into(), script.into_os_string()]
    );
}

#[test]
fn a_compiled_program_runs_as_itself() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = Home::new();
    let program = home.file("config/gnoblin/plugins/clock");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("an execute bit");
    let found = find(&home.environment(), "clock", None).expect("a compiled program");
    assert_eq!(found.kind, PluginKind::Executable);
    let command = program_command(&found).expect("a command");
    assert_eq!(command.argv, vec![program.into_os_string()]);
}

#[test]
fn a_native_library_and_a_program_of_one_name_in_one_directory_are_ambiguous() {
    let home = Home::new();
    let one = home.file("lib/gnoblin/plugins/libclock.so");
    let two = home.file("lib/gnoblin/plugins/clock.py");
    let error = find(&home.environment(), "clock", None).expect_err("ambiguous");
    assert_eq!(
        error,
        LookupError::Ambiguous {
            name: "clock".to_owned(),
            files: vec![one, two]
        }
    );
}

#[test]
fn a_path_may_name_a_program_directory() {
    let home = Home::new();
    home.file("work/tiler/package.json");
    let found = find(&home.environment(), "tiler", Some("tiler")).expect("the directory");
    assert_eq!(
        (found.path.clone(), found.kind, found.source),
        (home.path("work/tiler"), PluginKind::Node, Source::Path)
    );
    let command = program_command(&found).expect("a command");
    assert_eq!(
        command.argv,
        vec!["node".into(), home.path("work/tiler").into_os_string()]
    );
    assert_eq!(command.cwd, home.path("work/tiler"));
}

#[test]
fn python_runs_with_the_virtual_environment_beside_the_plugin_when_there_is_one() {
    let home = Home::new();
    let script = home.file("config/gnoblin/plugins/tint.py");
    let found = find(&home.environment(), "tint", None).expect("the plugin");
    assert_eq!(
        program_command(&found).expect("a command").argv,
        vec!["python3".into(), script.clone().into_os_string()]
    );
    let venv = home.file("config/gnoblin/plugins/.venv/bin/python");
    assert_eq!(
        program_command(&found).expect("a command").argv,
        vec![venv.into_os_string(), script.into_os_string()]
    );
}

#[test]
fn a_python_directory_with_no_main_says_so() {
    let home = Home::new();
    home.file("config/gnoblin/plugins/tint/pyproject.toml");
    let found = find(&home.environment(), "tint", None).expect("a Python project");
    let error = program_command(&found).expect_err("nothing to run");
    assert!(error.contains("no __main__.py"), "{error}");
}

/// The session's own variables a program plugin's values extend in these tests.
fn inherited(name: &str) -> Option<OsString> {
    match name {
        "PYTHONPATH" => Some("/home/k/py".into()),
        "NODE_OPTIONS" => Some("--max-old-space-size=64".into()),
        _ => None,
    }
}

#[test]
fn a_program_finds_the_installed_sdks_first_on_its_paths_and_keeps_the_users_entries() {
    let home = Home::new();
    home.file("lib/gnoblin/python/gnoblin.abi3.so");
    let hook = home.file("lib/gnoblin/node/gnoblin/register.mjs");
    let url = format!("file://{}", hook.display()).replace(' ', "%20");
    assert_eq!(
        program_environment(&home.environment(), inherited),
        vec![
            (
                "PYTHONPATH",
                OsString::from(format!("{}:/home/k/py", home.path("lib/gnoblin/python").display()))
            ),
            (
                "NODE_OPTIONS",
                OsString::from(format!("--import={url} --max-old-space-size=64"))
            ),
        ]
    );
    // With nothing of the user's, the SDK's entry is the whole value.
    assert_eq!(
        program_environment(&home.environment(), |_| None)[0].1,
        home.path("lib/gnoblin/python").into_os_string()
    );
}

#[test]
fn a_build_tree_has_its_sdks_under_sdk_beside_the_binary_and_a_missing_sdk_adds_nothing() {
    let home = Home::new();
    // A build tree: Cargo's binary `gnoblin` is a file where an install has the directory.
    home.file("lib/gnoblin");
    assert_eq!(program_environment(&home.environment(), inherited), Vec::new());
    home.file("lib/sdk/python/gnoblin.abi3.so");
    assert_eq!(
        program_environment(&home.environment(), |_| None),
        vec![("PYTHONPATH", home.path("lib/sdk/python").into_os_string())]
    );
    // The Node home counts only with its hook, which is what Node is told to import.
    home.file("lib/sdk/node/gnoblin/index.js");
    assert_eq!(program_environment(&home.environment(), |_| None).len(), 1);
    home.file("lib/sdk/node/gnoblin/register.mjs");
    assert_eq!(program_environment(&home.environment(), |_| None).len(), 2);
}

#[test]
fn the_hook_url_escapes_what_would_split_node_options() {
    let home = Home::new();
    let environment = Environment {
        core_libdir: Some(home.path("a dir%/lib")),
        ..home.environment()
    };
    home.file("a dir%/lib/gnoblin/node/gnoblin/register.mjs");
    let options = program_environment(&environment, |_| None);
    let value = options[0].1.to_str().expect("UTF-8");
    assert!(value.starts_with("--import=file:///"), "{value}");
    assert!(
        value.ends_with("/a%20dir%25/lib/gnoblin/node/gnoblin/register.mjs"),
        "{value}"
    );
    assert!(!value.contains(' '), "{value}");
}
