//! Each tier of the lookup, the precedence between tiers, and the XDG rules that decide where tiers 3 to 5 look.

mod support;

use std::ffi::OsString;
use std::path::PathBuf;

use gnoblin_plugin_lookup::{DiscoveryError, Environment, Request, Selection, Source, Tier};
use support::Sandbox;

/// The lookup when nobody asked for a shell: `Ok(None)` is the built-in desktop.
fn run(sandbox: &Sandbox) -> Result<Option<Selection>, DiscoveryError> {
    gnoblin_plugin_lookup::discover(&sandbox.environment, &Request::Discover)
}

/// The lookup of a request a test expects to select a shell or to fail.
fn discover(environment: &Environment, request: &Request) -> Result<Selection, DiscoveryError> {
    gnoblin_plugin_lookup::discover(environment, request).map(|selected| selected.expect("a shell is selected"))
}

fn chosen(sandbox: &Sandbox) -> Selection {
    discover(&sandbox.environment, &Request::Discover).unwrap_or_else(|error| panic!("a shell was expected: {error}"))
}

// Tier 1: the command line.

#[test]
fn a_path_on_the_command_line_is_relative_to_the_working_directory() {
    let sandbox = Sandbox::new();
    let file = sandbox.touch("work/mine.so");
    let selection = discover(&sandbox.environment, &Request::Path(PathBuf::from("./mine.so"))).expect("found");
    assert_eq!(selection.path, file);
    assert_eq!(selection.name, "mine");
    assert_eq!(selection.chosen_by, Tier::CommandLine);
    assert_eq!(selection.found_in, Tier::CommandLine);
}

#[test]
fn an_absolute_path_on_the_command_line_is_used_as_given() {
    let sandbox = Sandbox::new();
    let file = sandbox.touch("elsewhere/shell.so");
    let selection = discover(&sandbox.environment, &Request::Path(file.clone())).expect("found");
    assert_eq!(selection.path, file);
}

#[test]
fn the_command_line_beats_every_other_tier() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("work/mine.so");
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.touch("elsewhere/env.so");
    sandbox.write("home/.config/gnoblin/config.kdl", "myshell {\n    path \"a.so\"\n}\n");
    sandbox.touch("home/.local/share/gnoblin/shells/a.so");
    sandbox.environment.gnoblin_shell = Some(sandbox.at("elsewhere/env.so").into_os_string());
    let selection = discover(&sandbox.environment, &Request::Path(PathBuf::from("mine.so"))).expect("found");
    assert_eq!(selection.name, "mine");
    assert_eq!(selection.chosen_by, Tier::CommandLine);
}

#[test]
fn a_name_on_the_command_line_is_found_in_the_installed_shells() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.touch("home/.local/share/gnoblin/shells/tiler.so");
    sandbox.touch("home/.local/share/gnoblin/shells/lines.so");
    let selection = discover(&sandbox.environment, &Request::Name("lines".to_owned())).expect("found");
    assert_eq!(selection.name, "lines");
    assert_eq!(selection.chosen_by, Tier::CommandLine);
    assert_eq!(selection.found_in, Tier::UserShells);
}

#[test]
fn a_name_is_not_found_among_the_conventional_user_files() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    let error = discover(&sandbox.environment, &Request::Name("shell".to_owned())).expect_err("not installed");
    assert!(matches!(error, DiscoveryError::NameNotFound { .. }), "{error}");
}

#[test]
fn a_name_found_in_an_earlier_data_tier_shadows_a_later_one() {
    let sandbox = Sandbox::new();
    let user = sandbox.touch("home/.local/share/gnoblin/shells/tiler.so");
    sandbox.touch("usr/share/gnoblin/shells/tiler.so");
    let selection = discover(&sandbox.environment, &Request::Name("tiler".to_owned())).expect("found");
    assert_eq!(selection.found_in, Tier::UserShells);
    assert_eq!(selection.path, user);
}

#[test]
fn a_missing_path_on_the_command_line_does_not_fall_through() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    let error = discover(&sandbox.environment, &Request::Path(PathBuf::from("./nope.so"))).expect_err("missing");
    assert!(
        matches!(
            error,
            DiscoveryError::PathMissing {
                source: Source::CommandLine,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_missing_name_on_the_command_line_does_not_fall_through() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.environment.gnoblin_shell = Some(sandbox.touch("elsewhere/env.so").into_os_string());
    let error = discover(&sandbox.environment, &Request::Name("zzz".to_owned())).expect_err("missing");
    assert!(
        matches!(
            error,
            DiscoveryError::NameNotFound {
                source: Source::CommandLine,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_name_with_a_slash_is_not_a_name() {
    let sandbox = Sandbox::new();
    for name in ["a/b", "", ".", ".."] {
        let error = discover(&sandbox.environment, &Request::Name(name.to_owned())).expect_err("invalid");
        assert!(matches!(error, DiscoveryError::InvalidName { .. }), "{name}: {error}");
    }
}

// Tier 2: GNOBLIN_SHELL.

#[test]
fn gnoblin_shell_with_a_slash_is_a_path_relative_to_the_working_directory() {
    let mut sandbox = Sandbox::new();
    let file = sandbox.touch("work/sub/mine.so");
    sandbox.environment.gnoblin_shell = Some(OsString::from("sub/mine.so"));
    let selection = chosen(&sandbox);
    assert_eq!(selection.path, file);
    assert_eq!(selection.chosen_by, Tier::Environment);
}

#[test]
fn gnoblin_shell_without_a_slash_is_a_name() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("usr/share/gnoblin/shells/tiler.so");
    sandbox.environment.gnoblin_shell = Some(OsString::from("tiler"));
    let selection = chosen(&sandbox);
    assert_eq!(selection.name, "tiler");
    assert_eq!(selection.chosen_by, Tier::Environment);
    assert_eq!(selection.found_in, Tier::SystemShells);
}

#[test]
fn an_empty_gnoblin_shell_is_ignored() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.environment.gnoblin_shell = Some(OsString::new());
    assert_eq!(chosen(&sandbox).chosen_by, Tier::UserConfig);
}

#[test]
fn an_unresolvable_gnoblin_shell_is_an_error_and_does_not_fall_through() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.environment.gnoblin_shell = Some(OsString::from("./missing.so"));
    let error = run(&sandbox).expect_err("missing");
    assert!(
        matches!(
            error,
            DiscoveryError::PathMissing {
                source: Source::Environment,
                ..
            }
        ),
        "{error}"
    );
    sandbox.environment.gnoblin_shell = Some(OsString::from("nobody"));
    let error = run(&sandbox).expect_err("missing");
    assert!(
        matches!(
            error,
            DiscoveryError::NameNotFound {
                source: Source::Environment,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn gnoblin_shell_beats_the_directories() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/a.so");
    sandbox.touch("elsewhere/env.so");
    sandbox.environment.gnoblin_shell = Some(sandbox.at("elsewhere/env.so").into_os_string());
    assert_eq!(chosen(&sandbox).chosen_by, Tier::Environment);
}

// `config.kdl` is no tier: a shell is a plugin now, and a plugin is loaded from its own section.

#[test]
fn config_kdl_does_not_take_part_in_the_lookup() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.touch("usr/share/gnoblin/shells/tiler.so");
    sandbox.write(
        "home/.config/gnoblin/config.kdl",
        "tiler {\n    path \"/x/libtiler.so\"\n    isolate true\n}\nghost {\n    path \"ghost.so\"\n}\n",
    );
    let selection = chosen(&sandbox);
    assert_eq!(selection.chosen_by, Tier::UserConfig);
    assert_eq!(selection.name, "shell");
    assert!(selection.warnings.is_empty(), "{:?}", selection.warnings);
}

#[test]
fn a_config_kdl_that_cannot_be_read_does_not_stop_the_lookup() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.write("home/.config/gnoblin/config.kdl", "overview {\n");
    let selection = chosen(&sandbox);
    assert_eq!(selection.chosen_by, Tier::UserConfig);
    assert!(selection.warnings.is_empty(), "{:?}", selection.warnings);
}

// Tier 3: the conventional user shell.

#[test]
fn the_conventional_shell_is_shell_so() {
    let sandbox = Sandbox::new();
    let file = sandbox.touch("home/.config/gnoblin/shell.so");
    let selection = chosen(&sandbox);
    assert_eq!(selection.path, file);
    assert_eq!(selection.chosen_by, Tier::UserConfig);
    assert_eq!(selection.name, "shell");
}

#[test]
fn a_conventional_file_of_another_extension_is_not_a_shell() {
    let sandbox = Sandbox::new();
    for extension in ["py", "js", "mjs", "ts", "mts"] {
        sandbox.touch(&format!("home/.config/gnoblin/shell.{extension}"));
    }
    assert_eq!(run(&sandbox), Ok(None));
}

#[test]
fn a_conventional_file_beats_the_installed_shells() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.touch("home/.local/share/gnoblin/shells/default.so");
    assert_eq!(chosen(&sandbox).chosen_by, Tier::UserConfig);
}

#[test]
fn an_old_init_file_is_not_a_conventional_shell() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.config/gnoblin/init.so");
    sandbox.touch("home/.config/gnoblin/init.js");
    assert_eq!(run(&sandbox), Ok(None));
}

#[test]
fn a_directory_named_shell_is_not_a_conventional_shell() {
    let sandbox = Sandbox::new();
    sandbox.dir("home/.config/gnoblin/shell.so");
    assert_eq!(run(&sandbox), Ok(None));
}

// Tier 4: the user's installed shells.

#[test]
fn the_only_user_shell_is_chosen() {
    let sandbox = Sandbox::new();
    let file = sandbox.touch("home/.local/share/gnoblin/shells/tiler.so");
    let selection = chosen(&sandbox);
    assert_eq!(selection.path, file);
    assert_eq!(selection.chosen_by, Tier::UserShells);
    assert_eq!(selection.name, "tiler");
}

#[test]
fn a_shell_named_default_wins_inside_one_directory() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/aaa.so");
    sandbox.touch("home/.local/share/gnoblin/shells/default.so");
    sandbox.touch("home/.local/share/gnoblin/shells/zzz.so");
    assert_eq!(chosen(&sandbox).name, "default");
}

#[test]
fn several_shells_without_a_default_are_an_ambiguity() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/lines.so");
    sandbox.touch("home/.local/share/gnoblin/shells/tiler.so");
    match run(&sandbox).expect_err("ambiguous") {
        DiscoveryError::Ambiguous { candidates, .. } => {
            let names: Vec<&str> = candidates.iter().map(|candidate| candidate.name.as_str()).collect();
            assert_eq!(names, vec!["lines", "tiler"], "candidates are in name order");
        }
        other => panic!("expected an ambiguity, got {other}"),
    }
}

#[test]
fn two_forms_of_one_name_are_an_ambiguity_even_for_default() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/default.so");
    sandbox.touch("home/.local/share/gnoblin/shells/default/shell.so");
    sandbox.touch("home/.local/share/gnoblin/shells/other.so");
    match run(&sandbox).expect_err("ambiguous") {
        DiscoveryError::Ambiguous { candidates, .. } => {
            let names: Vec<&str> = candidates.iter().map(|candidate| candidate.name.as_str()).collect();
            assert_eq!(names, vec!["default", "default"]);
        }
        other => panic!("expected an ambiguity, got {other}"),
    }
}

#[test]
fn a_launcher_and_a_module_of_one_name_are_an_ambiguity() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/foo.so");
    sandbox.write("home/.local/share/gnoblin/shells/foo.toml", "path = \"/dev/null\"\n");
    assert!(matches!(run(&sandbox), Err(DiscoveryError::Ambiguous { .. })));
}

#[test]
fn a_named_shell_with_two_forms_is_an_ambiguity() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/foo.so");
    sandbox.touch("home/.local/share/gnoblin/shells/foo/shell.so");
    let error = discover(&sandbox.environment, &Request::Name("foo".to_owned())).expect_err("ambiguous");
    assert!(
        matches!(error, DiscoveryError::Ambiguous { trace: None, .. }),
        "{error}"
    );
}

#[test]
fn files_that_are_not_shells_are_not_candidates() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/README.md");
    sandbox.touch("home/.local/share/gnoblin/shells/.hidden.so");
    sandbox.touch("home/.local/share/gnoblin/shells/libtiler.so.1");
    sandbox.touch("home/.local/share/gnoblin/shells/Tiler.SO");
    sandbox.touch("home/.local/share/gnoblin/shells/lines.py");
    sandbox.touch("home/.local/share/gnoblin/shells/panel.ts");
    sandbox.dir("home/.local/share/gnoblin/shells/empty-dir");
    sandbox.touch("home/.local/share/gnoblin/shells/only.so");
    assert_eq!(chosen(&sandbox).name, "only");
}

#[test]
fn user_shells_beat_system_shells() {
    let sandbox = Sandbox::new();
    sandbox.touch("home/.local/share/gnoblin/shells/mine.so");
    sandbox.touch("usr/share/gnoblin/shells/theirs.so");
    assert_eq!(chosen(&sandbox).name, "mine");
}

// Tier 5: the system directories.

#[test]
fn the_first_data_directory_with_any_shell_decides() {
    let sandbox = Sandbox::new();
    sandbox.touch("usr-local/share/gnoblin/shells/local.so");
    sandbox.touch("usr/share/gnoblin/shells/system.so");
    let selection = chosen(&sandbox);
    assert_eq!(selection.name, "local");
    assert_eq!(selection.chosen_by, Tier::SystemShells);
}

#[test]
fn an_empty_earlier_data_directory_is_skipped() {
    let sandbox = Sandbox::new();
    sandbox.dir("usr-local/share/gnoblin/shells");
    sandbox.touch("usr/share/gnoblin/shells/system.so");
    assert_eq!(chosen(&sandbox).name, "system");
}

#[test]
fn each_data_directory_is_decided_on_its_own() {
    let sandbox = Sandbox::new();
    // `default` is in the later directory only: the earlier directory has several shells and no default, so it is
    // an ambiguity; the later default does not rescue it.
    sandbox.touch("usr-local/share/gnoblin/shells/a.so");
    sandbox.touch("usr-local/share/gnoblin/shells/b.so");
    sandbox.touch("usr/share/gnoblin/shells/default.so");
    assert!(matches!(run(&sandbox), Err(DiscoveryError::Ambiguous { .. })));
}

#[test]
fn xdg_data_dirs_order_is_precedence() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("a/gnoblin/shells/from-a.so");
    sandbox.touch("b/gnoblin/shells/from-b.so");
    sandbox.environment.xdg_data_dirs = Some(OsString::from(format!(
        "{}:{}",
        sandbox.at("b").display(),
        sandbox.at("a").display()
    )));
    assert_eq!(chosen(&sandbox).name, "from-b");
}

#[test]
fn a_relative_xdg_data_dirs_entry_is_ignored() {
    let mut sandbox = Sandbox::new();
    sandbox.touch("work/rel/gnoblin/shells/relative.so");
    sandbox.touch("abs/gnoblin/shells/absolute.so");
    sandbox.environment.xdg_data_dirs = Some(OsString::from(format!("rel:{}", sandbox.at("abs").display())));
    assert_eq!(chosen(&sandbox).name, "absolute");
}

// Nothing found.

#[test]
fn nothing_anywhere_selects_nothing_so_the_built_in_desktop_runs() {
    let sandbox = Sandbox::new();
    assert_eq!(run(&sandbox), Ok(None));
}

#[test]
fn a_shell_named_default_in_a_shells_directory_is_found_by_name() {
    let sandbox = Sandbox::new();
    sandbox.touch("usr/share/gnoblin/shells/default.so");
    sandbox.touch("home/.local/share/gnoblin/shells/default.so");
    let selection = discover(&sandbox.environment, &Request::Name("default".to_owned())).expect("found");
    assert_eq!(selection.found_in, Tier::UserShells);
}

// XDG home handling.

#[test]
fn an_absolute_xdg_config_home_replaces_dot_config() {
    let mut sandbox = Sandbox::new();
    sandbox.environment.xdg_config_home = Some(sandbox.at("cfg"));
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.touch("cfg/gnoblin/shell.so");
    let selection = chosen(&sandbox);
    assert_eq!(selection.path, sandbox.at("cfg/gnoblin/shell.so"));
}

#[test]
fn a_relative_xdg_config_home_is_ignored() {
    let mut sandbox = Sandbox::new();
    sandbox.environment.xdg_config_home = Some(PathBuf::from("relative"));
    sandbox.touch("home/.config/gnoblin/shell.so");
    sandbox.touch("work/relative/gnoblin/shell.so");
    assert_eq!(chosen(&sandbox).path, sandbox.at("home/.config/gnoblin/shell.so"));
}

#[test]
fn an_absolute_xdg_data_home_replaces_dot_local_share() {
    let mut sandbox = Sandbox::new();
    sandbox.environment.xdg_data_home = Some(sandbox.at("data"));
    sandbox.touch("home/.local/share/gnoblin/shells/home.so");
    sandbox.touch("data/gnoblin/shells/data.so");
    assert_eq!(chosen(&sandbox).name, "data");
}

#[test]
fn a_relative_xdg_data_home_is_ignored() {
    let mut sandbox = Sandbox::new();
    sandbox.environment.xdg_data_home = Some(PathBuf::from("relative"));
    sandbox.touch("home/.local/share/gnoblin/shells/home.so");
    sandbox.touch("work/relative/gnoblin/shells/rel.so");
    assert_eq!(chosen(&sandbox).name, "home");
}

#[test]
fn without_a_home_the_user_tiers_are_skipped_and_the_system_tiers_still_work() {
    let mut sandbox = Sandbox::new();
    sandbox.environment.home = None;
    sandbox.touch("usr/share/gnoblin/shells/system.so");
    assert_eq!(chosen(&sandbox).name, "system");
}

#[test]
fn a_relative_home_is_not_a_home() {
    let mut sandbox = Sandbox::new();
    sandbox.environment.home = Some(PathBuf::from("home"));
    sandbox.touch("work/home/.config/gnoblin/shell.so");
    assert_eq!(run(&sandbox), Ok(None));
}
