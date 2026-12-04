//! `gnoblinctl plugin list`: the discovery table of the installed plugins, from the real binary.
//!
//! The plugin sits in `$XDG_DATA_HOME/gnoblin/plugins` (tier 4), the only plugin there is, so the table must show it in
//! tier 4, with the default marker and its file as the location. A `config.kdl` beside it is no part of the
//! lookup. Only private temporary directories are used.

use std::fs;
use std::process::Command;

#[test]
fn plugin_list_names_an_installed_plugin_with_its_tier_location_and_default_marker() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let data = root.path().join("data");
    let config = root.path().join("config");
    let plugins = data.join("gnoblin/plugins");
    fs::create_dir_all(&plugins).expect("the plugins directory");
    fs::create_dir_all(config.join("gnoblin")).expect("the config directory");
    let plugin = plugins.join("demo.so");
    fs::write(&plugin, b"").expect("the plugin file");
    fs::write(config.join("gnoblin/config.kdl"), "overview false\n").expect("the config");

    let output = Command::new(env!("CARGO_BIN_EXE_gnoblinctl"))
        .args(["shell", "list"])
        .env("XDG_DATA_HOME", &data)
        .env("XDG_CONFIG_HOME", &config)
        .env("HOME", root.path())
        .env_remove("GNOBLIN_PLUGIN")
        .output()
        .expect("gnoblinctl runs");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "exit {:?}: {stdout}", output.status.code());

    let header: Vec<&str> = stdout
        .lines()
        .next()
        .expect("a header line")
        .split_whitespace()
        .collect();
    assert_eq!(header, ["NAME", "TIER", "DEFAULT", "LOCATION"], "{stdout}");
    let row: Vec<&str> = stdout
        .lines()
        .find(|line| line.split_whitespace().next() == Some("demo"))
        .unwrap_or_else(|| panic!("a row for demo: {stdout}"))
        .split_whitespace()
        .collect();
    assert_eq!(row[1..3], ["4", "yes"], "tier and default marker: {stdout}");
    assert_eq!(
        row[3],
        plugin.display().to_string(),
        "the location is the file: {stdout}"
    );
}
