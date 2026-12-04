//! `gnoblinctl plugin check PATH` from the real binary: the launcher's dry run of one plugin file, with no session.
//!
//! The launcher is `$GNOBLIN_LAUNCHER` (the gate sets it to the build tree's `gnoblin`), else the `gnoblin` beside `gnoblinctl`;
//! either needs `cargo xtask stage`, which puts the core it links beside it. The good plugin is the smallest core-only fixture,
//! built here into the plugins' own target directory; the corrupt one is a file of bytes that is no library.

use std::path::PathBuf;
use std::process::{Command, Output};

/// The launcher the check runs.
fn launcher() -> PathBuf {
    let launcher = std::env::var_os("GNOBLIN_LAUNCHER").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_gnoblinctl")).with_file_name("gnoblin"),
        PathBuf::from,
    );
    assert!(
        launcher.is_file(),
        "{} is not there: build it and stage its core (`cargo xtask stage`), or set GNOBLIN_LAUNCHER",
        launcher.display()
    );
    launcher
}

/// The fixture `gnoblin-fixture-plugin-min`, built into the plugins' target directory.
fn good_plugin() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-plugins");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(&root)
        .args(["build", "--locked", "-p", "gnoblin-fixture-plugin-min"])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .expect("cargo runs");
    assert!(
        output.status.success(),
        "the fixture builds:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target.join("debug/libplugin_min.so")
}

/// `gnoblinctl plugin check` with `arguments` after it, run against the launcher, in `dir`.
fn check(dir: &std::path::Path, arguments: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gnoblinctl"))
        .args(["plugin", "check"])
        .args(arguments)
        .current_dir(dir)
        .env("GNOBLIN_LAUNCHER", launcher())
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("gnoblinctl runs")
}

fn text(output: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_good_plugin_passes_and_a_corrupt_one_fails_with_the_loaders_reason() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let good = good_plugin();

    let output = check(dir.path(), &[good.as_os_str()]);
    let (out, err) = text(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{err}");
    assert_eq!(out, "ok\n", "{err}");

    let output = check(dir.path(), &[good.as_os_str(), std::ffi::OsStr::new("--json")]);
    let (out, err) = text(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{err}");
    let answer: serde_json::Value = serde_json::from_str(&out).expect("JSON");
    assert_eq!(answer["result"], "ok", "{answer}");
    assert_eq!(answer["plugin"], good.display().to_string(), "{answer}");

    // A file that is no library: relative to the working directory, refused with the loader's words and exit 1.
    std::fs::write(dir.path().join("libcorrupt.so"), b"this is not an ELF file").expect("the corrupt plugin");
    let output = check(dir.path(), &[std::ffi::OsStr::new("./libcorrupt.so")]);
    let (out, err) = text(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{err}");
    assert!(out.is_empty(), "nothing on standard output for a failure: {out}");
    assert!(err.contains("libcorrupt.so: "), "the plugin is named: {err}");
    let reason = err.split("libcorrupt.so: ").nth(1).unwrap_or_default();
    assert!(!reason.trim().is_empty(), "the reason is given: {err}");

    // A file that is not there.
    let output = check(dir.path(), &[std::ffi::OsStr::new("./libnowhere.so")]);
    let (out, err) = text(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{err}");
    assert!(err.contains("cannot find the plugin module"), "{err}");
}
