//! `gnoblinctl config validate`, from the real binary, with no session: the file it reads, the includes it follows and the
//! places it names. Only private temporary directories are used, and `XDG_CONFIG_HOME` points at one of them, so the
//! default file is the test's own.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// Runs `gnoblinctl config validate ARGS` with `config` as the config home and no session socket.
fn validate(config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gnoblinctl"))
        .args(["config", "validate"])
        .args(args)
        .env("XDG_CONFIG_HOME", config)
        .env("HOME", config)
        .env("XDG_RUNTIME_DIR", config)
        .env_remove("GNOBLIN_IPC_SOCKET")
        // No session file either: the one an outer session hands its programs is not this test's.
        .env_remove("GNOBLIN_CONFIG")
        .output()
        .expect("gnoblinctl runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A config home whose `gnoblin/config.kdl` is `main`, with the files of `extra` beside it.
fn config_home(main: &str, extra: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("a temporary directory");
    let dir = root.path().join("gnoblin");
    fs::create_dir_all(dir.join("conf.d")).expect("the config directory");
    fs::write(dir.join("config.kdl"), main).expect("config.kdl");
    for (name, body) in extra {
        fs::write(dir.join(name), body).expect("an included file");
    }
    root
}

#[test]
fn with_no_file_the_users_config_kdl_is_checked_with_everything_it_includes() {
    let root = config_home(
        "monitors {\n    global-scale 2\n}\ninclude \"conf.d/*.kdl\"\n",
        &[
            ("conf.d/10-output.kdl", "output \"DP-1\" {\n    scale 1.5\n}\n"),
            ("conf.d/20-compositor.kdl", "compositor {\n    debug true\n}\n"),
        ],
    );
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    assert_eq!(text(&run.stdout), "valid\n");
}

#[test]
fn a_problem_in_an_included_file_names_that_file_line_and_column_and_exits_1() {
    let root = config_home(
        "include \"conf.d/*.kdl\"\n",
        &[
            ("conf.d/10-fine.kdl", "compositor {\n    debug true\n}\n"),
            ("conf.d/20-bad.kdl", "\noutput \"DP-1\" {\n    scale 9\n}\n"),
        ],
    );
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(1), "stdout: {}", text(&run.stdout));
    let err = text(&run.stderr);
    assert!(err.contains("invalid-config"), "{err}");
    assert!(err.contains("20-bad.kdl:3:"), "the included file and the line: {err}");
    assert!(err.contains("output.DP-1.scale"), "the setting: {err}");
    assert!(text(&run.stdout).is_empty());
}

#[test]
fn a_file_that_appears_in_a_glob_directory_is_part_of_the_check() {
    let root = config_home("include \"conf.d/*.kdl\"\n", &[]);
    assert_eq!(
        validate(root.path(), &[]).status.code(),
        Some(0),
        "an empty conf.d is valid"
    );
    fs::write(
        root.path().join("gnoblin/conf.d/50-new.kdl"),
        "monitors {\n    global-scale 9\n}\n",
    )
    .expect("a new drop-in");
    let run = validate(root.path(), &[]);
    assert_eq!(
        run.status.code(),
        Some(1),
        "the new file is read: {}",
        text(&run.stdout)
    );
    assert!(text(&run.stderr).contains("50-new.kdl:2:"), "{}", text(&run.stderr));
}

#[test]
fn a_missing_config_kdl_is_valid_when_defaulted_and_refused_when_named() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    let out = text(&run.stdout);
    assert!(out.starts_with("valid\nnote: there is no "), "{out}");
    assert!(out.contains("built-in configuration"), "{out}");

    let named = root.path().join("absent.kdl");
    let run = validate(root.path(), &[named.to_str().expect("a UTF-8 path")]);
    assert_eq!(run.status.code(), Some(1));
    assert!(text(&run.stderr).contains("cannot read"), "{}", text(&run.stderr));
}

#[test]
fn a_turned_output_section_is_valid_without_a_warning() {
    let root = config_home(
        "output \"DP-1\" {\n    scale 1.5\n    transform \"rotate-90\"\n}\n",
        &[],
    );
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    let out = text(&run.stdout);
    assert!(out.starts_with("valid\n"), "{out}");
    assert!(
        !out.contains("warning: "),
        "every backend turns an output, so a turn is not warned about: {out}"
    );
}

#[test]
fn json_output_names_the_file_and_lists_the_warnings() {
    let root = config_home("cursr {\n    size 24\n}\n", &[]);
    let run = validate(root.path(), &["--json"]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    let json: serde_json::Value = serde_json::from_slice(&run.stdout).expect("JSON on stdout");
    assert_eq!(json["valid"], serde_json::json!(true));
    assert!(
        json["file"].as_str().is_some_and(|file| file.ends_with("config.kdl")),
        "{json}"
    );
    let warnings = json["warnings"].as_array().expect("a list of warnings");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.as_str().is_some_and(|text| text.contains("cursr"))),
        "a misspelt core section is a warning: {json}"
    );
}

#[test]
fn plugin_sections_are_checked_and_a_misspelt_core_section_is_a_warning() {
    let root = config_home(
        "overview false\nmy-tiler {\n    path \"~/libtiler.so\"\n    isolate true\n}\ncursr {\n    size 24\n}\n",
        &[],
    );
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    let out = text(&run.stdout);
    assert!(out.starts_with("valid\nwarning: "), "{out}");
    assert!(out.contains("cursr"), "{out}");
    let warnings: Vec<&str> = out.lines().filter(|line| line.starts_with("warning: ")).collect();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.contains("my-tiler") && !warning.contains("overview")),
        "plugin sections are no warning: {out}"
    );
    assert!(
        out.contains("plugin my-tiler: on, path ~/libtiler.so, isolate\n"),
        "{out}"
    );

    let root = config_home("my-tiler {\n    isolate \"yes\"\n}\n", &[]);
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(1), "stdout: {}", text(&run.stdout));
    assert!(text(&run.stderr).contains("config.kdl:2:"), "{}", text(&run.stderr));
}

#[test]
fn a_directory_given_as_the_file_is_refused() {
    let root = config_home("monitors {\n    global-scale 2\n}\n", &[]);
    let directory = root.path().join("gnoblin");
    let run = validate(root.path(), &[directory.to_str().expect("a UTF-8 path")]);
    assert_eq!(run.status.code(), Some(1), "stdout: {}", text(&run.stdout));
    assert!(text(&run.stderr).contains("cannot read"), "{}", text(&run.stderr));
}

#[test]
fn a_dangling_config_kdl_symlink_is_refused_and_not_reported_absent() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let dir = root.path().join("gnoblin");
    fs::create_dir_all(&dir).expect("the config directory");
    std::os::unix::fs::symlink(dir.join("nowhere.kdl"), dir.join("config.kdl")).expect("a dangling link");
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(1), "stdout: {}", text(&run.stdout));
    assert!(!text(&run.stdout).contains("there is no"), "{}", text(&run.stdout));
}

#[test]
fn json_output_for_a_refused_file_is_json_and_names_the_place() {
    let root = config_home("monitors {\n    global-scale 9\n}\n", &[]);
    let run = validate(root.path(), &["--json"]);
    assert_eq!(run.status.code(), Some(1), "stdout: {}", text(&run.stdout));
    let stderr = text(&run.stderr);
    let json: serde_json::Value =
        serde_json::from_str(stderr.trim()).unwrap_or_else(|error| panic!("{error}: {stderr}"));
    let rendered = json.to_string();
    assert!(rendered.contains("invalid-config"), "{rendered}");
    assert!(rendered.contains("config.kdl:2:"), "{rendered}");
}

/// The plugin lines `config validate` prints, in order: every bundled plugin without a section (as the build has them), then the
/// sections of the file.
fn plugin_lines(stdout: &str) -> Vec<&str> {
    stdout.lines().filter(|line| line.starts_with("plugin ")).collect()
}

#[test]
fn a_valid_file_prints_its_plugin_set_in_load_order() {
    let root = config_home(
        "my-tiler {\n    path \"/opt/t.so\"\n    watch true\n}\nnight-tint false\ninclude \"conf.d/*.kdl\"\n",
        &[(
            "conf.d/10-clock.kdl",
            "clock {\n    command \"uv run clock.py\"\n    isolate true\n}\n",
        )],
    );
    let run = validate(root.path(), &[]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    let stdout = text(&run.stdout);
    // The text names the plugins the file mentions; the bundled plugins it does not mention are on and listed by `--json`.
    let expected = [
        "plugin my-tiler: on, path /opt/t.so",
        "plugin night-tint: off",
        "plugin clock: on, command uv run clock.py, isolate",
    ];
    assert_eq!(plugin_lines(&stdout), expected, "{stdout}");
    // `watch` is a removed key: the file is valid and the line is a warning that names it.
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("config.kdl:3:5: `watch` is a removed key of the plugin section `my-tiler`")),
        "{stdout}"
    );

    let run = validate(root.path(), &["--json"]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", text(&run.stderr));
    let json: serde_json::Value = serde_json::from_slice(&run.stdout).expect("JSON");
    let names: Vec<&str> = json["plugins"]
        .as_array()
        .expect("a list of plugins")
        .iter()
        .map(|plugin| plugin["name"].as_str().expect("a name"))
        .collect();
    let mut expected: Vec<&str> = gnoblin_kdl::BUNDLED.to_vec();
    expected.extend(["my-tiler", "night-tint", "clock"]);
    assert_eq!(names, expected);
    assert_eq!(json["plugins"][gnoblin_kdl::BUNDLED.len() + 1]["enabled"], false);
}
