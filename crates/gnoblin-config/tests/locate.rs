//! Config location: one file, `config.kdl` in the config directory, whether it is there or not and whichever plugins run.
//!
//! The environment is supplied, not read, so a test proves each branch without touching the test runner's environment. The
//! temporary directory is the test kit's, so a failed run leaves nothing behind.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use gnoblin_config::{Environment, LocateError, locate};
use gnoblin_testkit::RuntimeDir;

/// `<root>/home` is the home; the data directories are inside the root too, so the host's `/usr/share` is not read.
fn home_under(root: &RuntimeDir) -> Environment {
    Environment {
        home: Some(root.join("home")),
        xdg_data_dirs: Some(OsString::from(root.join("share"))),
        ..Environment::default()
    }
}

/// Writes each of `names` in the home fallback's config directory and returns the environment for it.
fn home_with(root: &RuntimeDir, names: &[&str]) -> Environment {
    let directory = config_dir(root);
    fs::create_dir_all(&directory).expect("create the config directory");
    for name in names {
        fs::write(directory.join(name), "// a config\n").expect("write the config");
    }
    home_under(root)
}

fn config_dir(root: &RuntimeDir) -> PathBuf {
    root.join("home").join(".config").join("gnoblin")
}

#[test]
fn the_xdg_config_home_is_preferred_over_the_home_directory() {
    let root = RuntimeDir::new("locate-xdg").expect("temp dir");
    let environment = Environment {
        xdg_config_home: Some(root.join("config")),
        ..home_under(&root)
    };
    let found = locate(&environment).expect("a path");
    assert_eq!(found.path(), root.join("config").join("gnoblin").join("config.kdl"));
}

#[test]
fn a_relative_config_home_is_ignored() {
    let root = RuntimeDir::new("locate-relative").expect("temp dir");
    let environment = Environment {
        xdg_config_home: Some(Path::new("relative/config").to_path_buf()),
        ..home_under(&root)
    };
    let found = locate(&environment).expect("the home fallback");
    assert_eq!(found.path(), config_dir(&root).join("config.kdl"));
}

#[test]
fn a_missing_file_is_first_login() {
    let root = RuntimeDir::new("locate-first-login").expect("temp dir");
    let found = locate(&home_under(&root)).expect("a path");
    assert_eq!(found.path(), config_dir(&root).join("config.kdl"));
    assert!(!found.exists(), "nothing is installed yet, and that is not an error");
}

#[test]
fn without_a_home_or_a_config_home_there_is_no_path() {
    let environment = Environment {
        xdg_data_dirs: Some(OsString::from("/nonexistent/share")),
        ..Environment::default()
    };
    assert_eq!(locate(&environment), Err(LocateError::NoHome));
}

#[test]
fn config_kdl_is_the_configuration_when_it_exists_whatever_else_is_beside_it() {
    let root = RuntimeDir::new("locate-config-kdl").expect("temp dir");
    let environment = home_with(&root, &["config.kdl", "libmine.so"]);
    fs::create_dir_all(config_dir(&root).join("plugins")).expect("a plugin directory");
    let found = locate(&environment).expect("a path");
    assert_eq!(found.path(), config_dir(&root).join("config.kdl"));
    assert!(found.exists());
}

#[test]
fn a_config_kdl_that_cannot_be_parsed_is_still_the_file() {
    let root = RuntimeDir::new("locate-config-kdl-broken").expect("temp dir");
    let environment = home_with(&root, &[]);
    fs::write(config_dir(&root).join("config.kdl"), "overview {\n").expect("write config.kdl");
    let found = locate(&environment).expect("a path");
    assert_eq!(found.path(), config_dir(&root).join("config.kdl"));
    assert!(found.exists());
}

#[test]
fn a_directory_named_config_kdl_is_not_skipped() {
    // It exists, so it is the answer; the loader reports that it cannot be read.
    let root = RuntimeDir::new("locate-config-kdl-directory").expect("temp dir");
    let environment = home_with(&root, &[]);
    fs::create_dir(config_dir(&root).join("config.kdl")).expect("a directory");
    let found = locate(&environment).expect("a path");
    assert_eq!(found.path(), config_dir(&root).join("config.kdl"));
    assert!(found.exists());
}

#[test]
fn a_config_kdl_that_is_a_dangling_symlink_is_still_the_file() {
    // It is there as a link, so it is the answer; the loader reports that it points at nothing.
    let root = RuntimeDir::new("locate-config-kdl-dangling").expect("temp dir");
    let environment = home_with(&root, &[]);
    std::os::unix::fs::symlink(root.join("nowhere.kdl"), config_dir(&root).join("config.kdl")).expect("a symlink");
    let found = locate(&environment).expect("a path");
    assert_eq!(found.path(), config_dir(&root).join("config.kdl"));
    assert!(found.exists());
}
