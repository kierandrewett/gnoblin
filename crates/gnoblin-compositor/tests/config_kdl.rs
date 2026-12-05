//! A session whose configuration is a `config.kdl`: it starts from the file and the files it includes, applies an edit to any of
//! them while it runs, answers `config.reload` by reading them again, and keeps the file's sections over what a plugin commits.
//!
//! The setting the tests watch is a device's: the headless backend records what each virtual device was given, so an `input`
//! section of the file is seen to reach a mouse and a touchpad the way a plugin's committed document does
//! (`input_settings.rs`). Everything runs against a real session; the files are real files in a temporary directory, saved the
//! way an editor saves them (a temporary file renamed over the target).

mod support;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use gnoblin_backend::input_settings::Setting;
use gnoblin_backend::{DeviceInfo, DeviceKind, InputEvent};
use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;
use gnoblin_client::wire::NoticeKind;
use gnoblin_compositor::backend_select::HostView;
use gnoblin_compositor::{ConfigSource, DocumentHome, OutputTap, StartupDocument};
use gnoblin_config::Store;
use gnoblin_types::DeviceId;
use support::{Command, Session, wait_for};

const MOUSE: DeviceId = DeviceId::new(21);
const TOUCHPAD: DeviceId = DeviceId::new(22);

/// A configuration directory and a state directory, for one or more sessions.
struct Files {
    config: tempfile::TempDir,
    state: tempfile::TempDir,
    /// Where `config.kdl` is, relative to the configuration directory.
    file: &'static str,
}

impl Files {
    fn new() -> Files {
        Files {
            config: tempfile::tempdir().expect("a configuration directory"),
            state: tempfile::tempdir().expect("a state directory"),
            file: "config.kdl",
        }
    }

    /// Files whose `config.kdl` is `file`, in directories that do not exist yet.
    fn at(file: &'static str) -> Files {
        Files { file, ..Files::new() }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.config.path().join(relative)
    }

    /// Writes `text` where an editor that saves in place would.
    fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directories");
        fs::write(path, text).expect("the file");
    }

    /// Saves `text` the way most editors do: a temporary file, renamed over the target.
    fn save(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        let temporary = path.with_extension("kdl.swp");
        fs::write(&temporary, text).expect("the temporary file");
        fs::rename(&temporary, &path).expect("the rename over the target");
    }

    fn source(&self) -> ConfigSource {
        ConfigSource::new(
            self.path(self.file),
            gnoblin_kdl::Options {
                home: Some(self.config.path().to_path_buf()),
                ..gnoblin_kdl::Options::default()
            },
        )
    }

    fn home(&self) -> DocumentHome {
        DocumentHome::new(Store::new(self.state.path()), self.path(self.file))
    }

    /// Configures a session to start from `config.kdl`, as the process does, on the headless backend.
    fn configure(&self, config: &mut gnoblin_compositor::SessionConfig, tap: &OutputTap) {
        config.output_tap = Some(tap.clone());
        StartupDocument::from_config_file(self.source(), Some(self.home()))
            .apply_with(config, Some("headless"), &HostView::default(), None)
            .expect("the headless backend is chosen");
    }

    /// A session that starts from the files, and the tap its devices are seen through.
    fn start(&self) -> (Session, OutputTap) {
        let tap = OutputTap::new();
        let session = Session::start_configured(None, |config| self.configure(config, &tap));
        (session, tap)
    }
}

/// Adds a mouse and a touchpad to the session behind `tap`, once it serves.
fn add_devices(tap: &OutputTap) {
    wait_for("the session serves", || {
        tap.push_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(MOUSE, "mouse", DeviceKind::Mouse),
        })
        .then_some(())
    });
    assert!(tap.push_input(InputEvent::DeviceAdded {
        device: DeviceInfo::new(TOUCHPAD, "touchpad", DeviceKind::Touchpad),
    }));
}

/// Waits until `device` holds exactly `expected`.
#[track_caller]
fn wait_for_settings(tap: &OutputTap, device: DeviceId, expected: &[Setting]) {
    wait_for(&format!("device {device} holds {expected:?}"), || {
        (tap.device_settings(device).as_deref() == Some(expected)).then_some(())
    });
}

const MOUSE_FAST: &str = "input {\n    mouse {\n        speed 0.5\n    }\n}\n";
const TOUCHPAD_TAP: &str = "input {\n    touchpad {\n        tap-to-click #true\n    }\n}\n";

#[test]
fn a_setting_from_an_included_file_applies_at_start() {
    let files = Files::new();
    files.write(
        "config.kdl",
        "// the settings live in conf.d\ninclude \"conf.d/*.kdl\"\n",
    );
    files.write("conf.d/10-input.kdl", MOUSE_FAST);
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    wait_for_settings(&tap, TOUCHPAD, &[]);
}

#[test]
fn a_live_edit_of_an_included_file_applies_when_it_is_saved_over_the_old_one() {
    let files = Files::new();
    files.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    files.write("conf.d/10-input.kdl", MOUSE_FAST);
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    files.save("conf.d/10-input.kdl", TOUCHPAD_TAP);
    wait_for_settings(&tap, MOUSE, &[]);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
}

#[test]
fn an_edit_of_config_kdl_itself_applies() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    files.save("config.kdl", TOUCHPAD_TAP);
    wait_for_settings(&tap, MOUSE, &[]);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
}

#[test]
fn a_new_file_in_a_glob_directory_applies_and_a_removed_one_takes_its_settings_back() {
    let files = Files::new();
    // The drop-in directory does not exist yet: creating it counts.
    files.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[]);

    files.write("conf.d/20-mouse.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    // A second file in the directory that already exists.
    files.write(
        "conf.d/30-touchpad.kdl",
        "input {\n    touchpad {\n        tap-to-click #true\n    }\n}\n",
    );
    // `input` is one section and the later file replaces it whole only where it names the same leaf: the two files merge.
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    fs::remove_file(files.path("conf.d/20-mouse.kdl")).expect("remove the first file");
    wait_for_settings(&tap, MOUSE, &[]);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
}

#[test]
fn a_file_in_a_new_subdirectory_of_a_deep_glob_applies_when_a_file_one_level_down_is_read_too() {
    let files = Files::new();
    files.write("config.kdl", "include \"conf.d/**/*.kdl\"\n");
    // A file one level down: its directory is watched as the parent of a file read, and is part of the deep glob's tree too.
    files.write("conf.d/sub/10-a.kdl", "// nothing yet\n");
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[]);

    // A new directory below it is followed by the deep glob's watch, so a file created in it is read. The pause lets the
    // watcher add the new directory before the file is in it.
    fs::create_dir(files.path("conf.d/sub/nested")).expect("the new directory");
    std::thread::sleep(std::time::Duration::from_millis(500));
    files.write("conf.d/sub/nested/20-b.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
}

#[test]
fn a_symlinked_drop_in_directory_pointed_at_another_profile_applies_that_profiles_files() {
    let files = Files::new();
    files.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    files.write("profiles/work/10-input.kdl", MOUSE_FAST);
    files.write("profiles/home/10-input.kdl", TOUCHPAD_TAP);
    std::os::unix::fs::symlink("profiles/work", files.path("conf.d")).expect("the link");
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    // Pointed at the other profile the way `ln -sfn` does it: a new link renamed over the old one.
    let temporary = files.path("conf.d.new");
    std::os::unix::fs::symlink("profiles/home", &temporary).expect("the new link");
    fs::rename(&temporary, files.path("conf.d")).expect("the rename over the link");
    wait_for_settings(&tap, MOUSE, &[]);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);

    // The new target's files are the ones watched now: an edit there applies.
    files.save("profiles/home/10-input.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    wait_for_settings(&tap, TOUCHPAD, &[]);
}

#[test]
fn a_syntax_error_keeps_the_running_configuration_and_repairing_the_file_applies_it() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let (session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    files.save("config.kdl", "input {\n    touchpad {\n");
    // The reload is refused with the place of the error, and the mouse keeps its setting.
    let refused = wait_for("a reload names the syntax error", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (reload.code != 0).then_some(reload)
    });
    assert!(refused.err.contains("config.kdl:"), "{}", refused.err);
    assert_eq!(tap.device_settings(MOUSE).as_deref(), Some(&[Setting::Speed(0.5)][..]));

    files.save("config.kdl", TOUCHPAD_TAP);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    wait_for_settings(&tap, MOUSE, &[]);
}

#[test]
fn gnoblinctl_config_reload_reads_the_files_without_a_runtime() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let (session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    files.save("config.kdl", TOUCHPAD_TAP);
    let reload = Command::run(session.socket(), &["config", "reload"]);
    assert_eq!(reload.code, 0, "{}", reload.err);
    assert!(reload.out.starts_with("reloaded: revision "), "{}", reload.out);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
}

/// The runtime's connection to `ends`.
fn runtime(ends: &mut Vec<(String, std::os::unix::net::UnixStream)>) -> Client<UnixTransport> {
    let (_, stream) = ends.pop().expect("the runtime's end");
    Client::connect(
        UnixTransport::from_stream(stream).expect("a transport"),
        gnoblin_compositor::version(),
    )
    .expect("the handshake")
}

/// The accepted document as text.
fn document_of(runtime: &mut Client<UnixTransport>) -> String {
    let (_, document) = runtime
        .configuration()
        .expect("the configuration is readable")
        .expect("a document is accepted");
    String::from_utf8(document).expect("a JSON document")
}

#[test]
fn a_section_of_config_kdl_replaces_the_plugins_and_the_plugins_other_sections_stay() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let tap = OutputTap::new();
    let (_session, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    // The plugin's document names `input` too, and a section the file does not have.
    runtime
        .commit_config(br#"{"input":{"touchpad":{"tap-to-click":true}},"keyring":{"enabled":false}}"#)
        .expect("the runtime commits");
    let document = document_of(&mut runtime);
    assert!(document.contains(r#""keyring":{"enabled":false}"#), "{document}");
    assert!(
        document.contains(r#""speed":0.5"#),
        "the file's section is in force: {document}"
    );
    assert!(
        !document.contains("tap-to-click"),
        "the plugin's `input` is replaced whole: {document}"
    );
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    wait_for_settings(&tap, TOUCHPAD, &[]);

    // An edit of the file keeps what the plugin committed under it.
    files.save("config.kdl", TOUCHPAD_TAP);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    let document = document_of(&mut runtime);
    assert!(document.contains(r#""keyring":{"enabled":false}"#), "{document}");
}

#[test]
fn a_section_with_a_problem_is_dropped_at_start_and_the_rest_is_used() {
    let files = Files::new();
    files.write(
        "config.kdl",
        "input {\n    mouse {\n        speed \"fast\"\n    }\n}\nkeyring {\n    enabled #false\n}\n",
    );
    let tap = OutputTap::new();
    let (_session, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    let document = document_of(&mut runtime);
    assert!(document.contains(r#""keyring":{"enabled":false}"#), "{document}");
    assert!(
        !document.contains("speed"),
        "the section with the problem is dropped: {document}"
    );
    wait_for_settings(&tap, MOUSE, &[]);
}

#[test]
fn a_section_with_a_problem_keeps_its_last_accepted_value_while_the_session_runs() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let tap = OutputTap::new();
    let (_session, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    files.save(
        "config.kdl",
        "input {\n    mouse {\n        speed \"fast\"\n    }\n}\nkeyring {\n    enabled #false\n}\n",
    );
    wait_for("the keyring section applies", || {
        document_of(&mut runtime)
            .contains(r#""keyring":{"enabled":false}"#)
            .then_some(())
    });
    let document = document_of(&mut runtime);
    assert!(
        document.contains(r#""speed":0.5"#),
        "the mouse keeps its value: {document}"
    );
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
}

#[test]
fn a_config_kdl_that_cannot_be_read_starts_from_the_last_accepted_document() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let (first, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    first.stop().expect("the first session stops");

    // The next login finds a file nobody can parse: the last accepted document is what it starts from.
    files.write("config.kdl", "input {\n    mouse {\n");
    let (_second, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
}

/// What the plugin host committed lies under `config.kdl` at the next login: a section the file leaves out is what the plugins wrote,
/// and a section the file named when they wrote is not kept for them, so deleting it from the file between logins puts it back to its
/// default.
#[test]
fn the_next_login_lays_config_kdl_over_what_the_plugins_wrote_and_a_deleted_section_stays_deleted() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let tap = OutputTap::new();
    let (first, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut plugin_host = runtime(&mut ends);
    // A touchpad setting under the file's `input`, which is not in force, and a keyring setting the file leaves to the plugins.
    plugin_host
        .commit_config(PLUGIN_DOCUMENT)
        .expect("the plugin host commits");
    let document = document_of(&mut plugin_host);
    assert!(document.contains(r#""keyring":{"enabled":false}"#), "{document}");
    drop(plugin_host);
    first.stop().expect("the first session stops");

    // The next login's file names no section.
    files.write("config.kdl", "");
    let tap = OutputTap::new();
    let (_second, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut plugin_host = runtime(&mut ends);
    add_devices(&tap);
    let document = document_of(&mut plugin_host);
    assert!(
        document.contains(r#""keyring":{"enabled":false}"#),
        "what the plugins wrote is in force from the start: {document}"
    );
    assert!(
        !document.contains(r#""input":"#),
        "neither the file's old `input` nor the plugins' value under it comes back: {document}"
    );
    wait_for_settings(&tap, MOUSE, &[]);
    wait_for_settings(&tap, TOUCHPAD, &[]);
}

/// A numeric property of an output, as `output get` prints it.
#[track_caller]
fn number(session: &Session, id: u64, property: &str) -> f64 {
    let value = session.ctl(&["output", "get", &id.to_string(), property]).ok();
    value
        .out
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("`{property}` is a number, got {:?}", value.out))
}

#[test]
fn an_output_section_applies_to_its_connector_and_its_removal_puts_the_connector_back() {
    let files = Files::new();
    files.write("config.kdl", "// no outputs yet\n");
    let (session, _tap) = files.start();
    let id: u64 = wait_for("an output is listed", || {
        let list = session.ctl(&["output", "list"]).ok();
        list.out
            .lines()
            .next()
            .and_then(|line| line.split('\t').next())
            .and_then(|id| id.parse().ok())
    });
    let name = session.ctl(&["output", "get", &id.to_string(), "name"]).ok().out;
    let name = name.trim().trim_matches('"').to_owned();
    let before = number(&session, id, "scale");
    assert!(
        (before - 2.0).abs() > f64::EPSILON,
        "the output does not start at scale 2"
    );

    files.save("config.kdl", &format!("output \"{name}\" {{\n    scale 2\n}}\n"));
    wait_for("the section's scale", || {
        ((number(&session, id, "scale") - 2.0).abs() < f64::EPSILON).then_some(())
    });

    // A document with no section for the connector puts it back to its defaults.
    files.save("config.kdl", "// the section is gone\n");
    wait_for("the default scale again", || {
        ((number(&session, id, "scale") - before).abs() < f64::EPSILON).then_some(())
    });
}

/// A `config.kdl` whose section the headless output cannot take at the mode it starts in: a factor of 16 on 1024x768 needs a
/// 16384x12288 surface, past the renderer's limit, while a 320x240 mode (5120x3840) is within it.
fn undrivable() -> String {
    format!(
        "output \"{}\" {{\n    supersample 16\n}}\n",
        gnoblin_backend::headless::DEFAULT_CONNECTOR
    )
}

/// Starts a session from the undrivable section, which the output refuses, then drives the output at a mode the factor fits
/// with `output call apply`. The document says nothing new, so nothing retries the section by itself. Returns the session and
/// the output's object id.
fn refused_section(files: &Files) -> (Session, OutputTap, u64) {
    files.write("config.kdl", &undrivable());
    let (session, tap) = files.start();
    let id: u64 = wait_for("an output is listed", || {
        let list = session.ctl(&["output", "list"]).ok();
        list.out
            .lines()
            .next()
            .and_then(|line| line.split('\t').next())
            .and_then(|id| id.parse().ok())
    });
    let name = session.ctl(&["output", "get", &id.to_string(), "name"]).ok().out;
    assert_eq!(
        name.trim().trim_matches('"'),
        gnoblin_backend::headless::DEFAULT_CONNECTOR,
        "the section names the output"
    );
    let apply = session.ctl(&["output", "call", &id.to_string(), "apply", "mode=320x240@60"]);
    assert_eq!(apply.code, 0, "the mode is served: {}", apply.err);
    wait_for("the 320x240 mode", || {
        let mode = session.ctl(&["output", "get", &id.to_string(), "mode"]).ok().out;
        mode.trim().trim_matches('"').starts_with("320x240").then_some(())
    });
    assert!(
        (number(&session, id, "supersample") - 1.0).abs() < f64::EPSILON,
        "the output refused the factor at the mode it started in"
    );
    (session, tap, id)
}

#[test]
fn gnoblinctl_config_reload_of_an_unchanged_file_retries_an_output_section_the_output_refused() {
    let files = Files::new();
    let (session, _tap, id) = refused_section(&files);
    let reload = Command::run(session.socket(), &["config", "reload"]);
    assert_eq!(reload.code, 0, "{}", reload.err);
    wait_for("the section's factor", || {
        ((number(&session, id, "supersample") - 16.0).abs() < f64::EPSILON).then_some(())
    });
}

#[test]
fn saving_config_kdl_again_unchanged_retries_an_output_section_the_output_refused() {
    let files = Files::new();
    let (session, _tap, id) = refused_section(&files);
    files.save("config.kdl", &undrivable());
    wait_for("the section's factor", || {
        ((number(&session, id, "supersample") - 16.0).abs() < f64::EPSILON).then_some(())
    });
}

/// The runtime's document in `files`' session, committed as the plugin would: a touchpad setting and a keyring one.
const PLUGIN_DOCUMENT: &[u8] = br#"{"input":{"touchpad":{"tap-to-click":true}},"keyring":{"enabled":false}}"#;

#[test]
fn a_config_kdl_created_after_the_session_started_applies_and_deleting_it_goes_back_to_the_plugins_document() {
    let files = Files::new();
    let tap = OutputTap::new();
    let (session, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    // No file yet: the session's configuration is what the plugin commits.
    runtime.commit_config(PLUGIN_DOCUMENT).expect("the runtime commits");
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    wait_for_settings(&tap, MOUSE, &[]);

    // The file appears: it is read and applied, and it is laid over the plugin's document from then on.
    files.write("config.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    wait_for_settings(&tap, TOUCHPAD, &[]);
    let document = document_of(&mut runtime);
    assert!(document.contains(r#""keyring":{"enabled":false}"#), "{document}");
    // `config.reload` is answered from the file now, with no one to ask.
    let reload = Command::run(session.socket(), &["config", "reload"]);
    assert_eq!(reload.code, 0, "{}", reload.err);
    // What the plugin commits goes under the file.
    runtime
        .commit_config(PLUGIN_DOCUMENT)
        .expect("the runtime commits again");
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    wait_for_settings(&tap, TOUCHPAD, &[]);

    // The file is deleted: the plugin's document is the configuration again, and the directory is still watched.
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    wait_for_settings(&tap, MOUSE, &[]);
    files.write("config.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
}

#[test]
fn a_config_kdl_in_a_directory_that_does_not_exist_yet_is_picked_up_when_the_directory_and_file_appear() {
    // `gnoblin/` is not there when the session starts, as on a first login.
    let files = Files::at("gnoblin/config.kdl");
    let (_session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[]);

    files.write("gnoblin/config.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
}

#[test]
fn a_config_kdl_that_appears_broken_is_refused_and_a_repaired_one_applies() {
    let files = Files::new();
    let (session, tap) = files.start();
    add_devices(&tap);
    files.write("config.kdl", "input {\n    mouse {\n");
    let refused = wait_for("a reload names the syntax error", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (reload.code != 0).then_some(reload)
    });
    assert!(refused.err.contains("config.kdl:"), "{}", refused.err);
    wait_for_settings(&tap, MOUSE, &[]);
    files.save("config.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
}

#[test]
fn a_plugin_commit_after_a_broken_config_kdl_start_keeps_the_last_accepted_file_settings() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let (first, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    first.stop().expect("the first session stops");

    files.write("config.kdl", "input {\n    mouse {\n");
    let tap = OutputTap::new();
    let (_second, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    // The plugin commits while the file is still broken: the file's last accepted sections stay over it.
    runtime.commit_config(PLUGIN_DOCUMENT).expect("the runtime commits");
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    let document = document_of(&mut runtime);
    assert!(document.contains(r#""speed":0.5"#), "{document}");
}

#[test]
fn a_config_kdl_that_appears_broken_does_not_take_over_the_plugins_last_good_document() {
    let files = Files::new();
    let plugin_settings_home = DocumentHome::new(Store::new(files.state.path()), files.path("plugin.so"));
    let tap = OutputTap::new();
    let (session, mut ends) = Session::start_privileged_configured(&["plugin-host"], |config| {
        config.output_tap = Some(tap.clone());
        StartupDocument::from_config_file(
            files
                .source()
                .with_plugin_settings_home(Some(plugin_settings_home.clone())),
            Some(plugin_settings_home.clone()),
        )
        .apply_with(config, Some("headless"), &HostView::default(), None)
        .expect("the headless backend is chosen");
    });
    let mut runtime = runtime(&mut ends);
    runtime.commit_config(PLUGIN_DOCUMENT).expect("the runtime commits");
    files.write("config.kdl", "input {\n    mouse {\n");
    wait_for("a reload names the syntax error", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (reload.code != 0).then_some(())
    });
    runtime
        .commit_config(br#"{"keyring":{"enabled":true}}"#)
        .expect("the runtime commits again");
    let store = Store::new(files.state.path());
    wait_for("the plugin's last good is the second commit", || {
        let kept = store.load(&files.path("plugin.so")).ok()?;
        kept.config
            .keyring
            .and_then(|keyring| keyring.enabled)
            .filter(|enabled| *enabled)
            .map(|_| ())
    });
    assert!(
        store.load(&files.path("config.kdl")).is_err(),
        "nothing is kept for a config.kdl that never read"
    );
}

#[test]
fn a_config_kdl_that_is_broken_at_the_first_start_does_not_take_over_the_plugins_last_good_document() {
    let files = Files::new();
    let store = Store::new(files.state.path());
    let plugin = files.path("plugin.so");
    // The plugin has a last good document; this `config.kdl` has never been read, and is broken from the start.
    let kept = gnoblin_config::Config::from_json_bytes(br#"{"cursor":{"size":24}}"#).expect("a document");
    store.save(&plugin, &kept).expect("kept for the plugin");
    files.write("config.kdl", "input {\n    mouse {\n");
    let plugin_settings_home = DocumentHome::new(store.clone(), plugin.clone());
    let tap = OutputTap::new();
    let (_session, mut ends) = Session::start_privileged_configured(&["plugin-host"], |config| {
        config.output_tap = Some(tap.clone());
        // As the process builds them: the file exists, so the document is filed under it; the plugin's home is the fallback.
        StartupDocument::from_config_file(
            files
                .source()
                .with_plugin_settings_home(Some(plugin_settings_home.clone())),
            Some(files.home()),
        )
        .apply_with(config, Some("headless"), &HostView::default(), None)
        .expect("the headless backend is chosen");
    });
    let mut runtime = runtime(&mut ends);
    runtime
        .commit_config(br#"{"keyring":{"enabled":true}}"#)
        .expect("the runtime commits");
    wait_for("the plugin's last good is the commit", || {
        let kept = store.load(&plugin).ok()?;
        kept.config
            .keyring
            .and_then(|keyring| keyring.enabled)
            .filter(|enabled| *enabled)
            .map(|_| ())
    });
    assert!(
        store.load(&files.path("config.kdl")).is_err(),
        "nothing is kept for a config.kdl that never read"
    );
}

#[test]
fn deleting_the_config_kdl_of_a_session_with_no_plugin_home_keeps_the_files_last_good_and_not_the_plugins_commit() {
    let files = Files::new();
    files.write("config.kdl", MOUSE_FAST);
    let store = Store::new(files.state.path());
    let tap = OutputTap::new();
    // No plugin was located, so there is no home for the plugin's document.
    let (session, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    wait_for("the reload sees the file gone", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (reload.code == 0).then_some(())
    });
    wait_for_settings(&tap, MOUSE, &[]);
    runtime.commit_config(PLUGIN_DOCUMENT).expect("the runtime commits");
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    let kept = store
        .load(&files.path("config.kdl"))
        .expect("the file's last good is kept");
    assert!(
        kept.config.keyring.is_none(),
        "the plugin's commit is not filed under a config.kdl that is gone"
    );
}

#[test]
fn a_config_kdl_that_appears_in_a_session_that_kept_nothing_is_kept_from_then_on() {
    let files = Files::new();
    let store = Store::new(files.state.path());
    let tap = OutputTap::new();
    // No plugin was located and no file is there: the session has a store but nowhere filed yet.
    let (_session, _ends) = Session::start_privileged_configured(&["plugin-host"], |config| {
        config.output_tap = Some(tap.clone());
        StartupDocument::from_config_file(files.source().with_store(Some(store.clone())), None)
            .apply_with(config, Some("headless"), &HostView::default(), None)
            .expect("the headless backend is chosen");
    });
    add_devices(&tap);
    files.write("config.kdl", MOUSE_FAST);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    wait_for("the file's document is kept", || {
        store.load(&files.path("config.kdl")).ok().map(|_| ())
    });
}

/// The ends of a privileged session's connections.
type Ends = Vec<(String, std::os::unix::net::UnixStream)>;

/// A session over `files` whose plugin's document is filed under `plugin.so`, filing the file's own document under `home`.
fn start_with_plugin_home(files: &Files, tap: &OutputTap, home: Option<DocumentHome>) -> (Session, Ends) {
    let plugin_settings_home = DocumentHome::new(Store::new(files.state.path()), files.path("plugin.so"));
    Session::start_privileged_configured(&["plugin-host"], |config| {
        config.output_tap = Some(tap.clone());
        StartupDocument::from_config_file(
            files
                .source()
                .with_plugin_settings_home(Some(plugin_settings_home.clone())),
            home.clone(),
        )
        .apply_with(config, Some("headless"), &HostView::default(), None)
        .expect("the headless backend is chosen");
    })
}

#[test]
fn a_config_kdl_broken_at_the_first_start_with_no_plugin_home_keeps_nothing() {
    let files = Files::new();
    files.write("config.kdl", "input {\n    mouse {\n");
    let (session, tap) = files.start();
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[]);
    // A reload is answered by the dispatcher, which reads the file because it is there, and refuses it.
    let reload = Command::run(session.socket(), &["config", "reload"]);
    assert_ne!(reload.code, 0, "the file is still broken");
    let store = Store::new(files.state.path());
    assert!(
        store.load(&files.path("config.kdl")).is_err(),
        "the defaults a broken file falls back to are not kept as its last good document"
    );
}

#[test]
fn a_config_kdl_broken_at_the_first_start_leaves_an_empty_plugin_store_empty() {
    let files = Files::new();
    files.write("config.kdl", "input {\n    mouse {\n");
    let tap = OutputTap::new();
    let (session, _ends) = start_with_plugin_home(&files, &tap, Some(files.home()));
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[]);
    let reload = Command::run(session.socket(), &["config", "reload"]);
    assert_ne!(reload.code, 0, "the file is still broken");
    let store = Store::new(files.state.path());
    assert!(
        store.load(&files.path("plugin.so")).is_err(),
        "nothing is filed for the plugin before it commits"
    );
    assert!(store.load(&files.path("config.kdl")).is_err());
}

/// The plugin's last good document, kept from an earlier session.
fn keep_for_the_plugin(files: &Files) -> Store {
    let store = Store::new(files.state.path());
    let kept = gnoblin_config::Config::from_json_bytes(br#"{"cursor":{"size":24}}"#).expect("a document");
    store
        .save(&files.path("plugin.so"), &kept)
        .expect("kept for the plugin");
    store
}

/// The cursor size the store keeps for the plugin.
fn plugin_cursor(files: &Files, store: &Store) -> Option<i64> {
    store
        .load(&files.path("plugin.so"))
        .ok()
        .and_then(|kept| kept.config.cursor)
        .and_then(|cursor| cursor.size)
}

#[test]
fn deleting_config_kdl_before_the_plugin_commits_files_no_empty_document_for_the_plugin() {
    let files = Files::new();
    let store = keep_for_the_plugin(&files);
    files.write("config.kdl", MOUSE_FAST);
    let tap = OutputTap::new();
    let (session, _ends) = start_with_plugin_home(&files, &tap, Some(files.home()));
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    wait_for("the reload sees the file gone", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (reload.code == 0).then_some(())
    });
    wait_for_settings(&tap, MOUSE, &[]);
    // The store keeps one document. The plugin has committed nothing, so nothing is filed for it: the file's last accepted
    // document stays, and no empty document takes its place under the plugin.
    assert!(
        store.load(&files.path("plugin.so")).is_err(),
        "no empty document is filed for the plugin"
    );
    let kept = store
        .load(&files.path("config.kdl"))
        .expect("the file's last good document");
    assert!(kept.config.input.is_some(), "{:?}", kept.config);
}

#[test]
fn a_config_kdl_that_appears_broken_and_is_deleted_leaves_the_plugins_last_good_document() {
    let files = Files::new();
    let store = keep_for_the_plugin(&files);
    let plugin_settings_home = DocumentHome::new(store.clone(), files.path("plugin.so"));
    let tap = OutputTap::new();
    // No file at the start: the session's document is filed under the plugin.
    let (session, _ends) = start_with_plugin_home(&files, &tap, Some(plugin_settings_home));
    add_devices(&tap);
    files.write("config.kdl", "input {\n    mouse {\n");
    wait_for("a reload names the syntax error", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (reload.code != 0).then_some(())
    });
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    // The file never applied, so the session is not a `config.kdl` session and the reload is no longer answered from it.
    wait_for("the reload no longer reads the file", || {
        let reload = Command::run(session.socket(), &["config", "reload"]);
        (!reload.err.contains("config.kdl:")).then_some(())
    });
    assert_eq!(plugin_cursor(&files, &store), Some(24));
    assert!(store.load(&files.path("config.kdl")).is_err());
}

#[test]
fn config_kdl_deleted_and_written_again_applies_the_new_file_and_files_it_under_the_file() {
    let files = Files::new();
    let store = keep_for_the_plugin(&files);
    files.write("config.kdl", MOUSE_FAST);
    let tap = OutputTap::new();
    let (_session, mut ends) = start_with_plugin_home(&files, &tap, Some(files.home()));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    runtime.commit_config(PLUGIN_DOCUMENT).expect("the runtime commits");
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    // An editor that saves by deleting the file and writing it again.
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    files.write("config.kdl", "cursor {\n    size 48\n}\n");
    wait_for_settings(&tap, MOUSE, &[]);
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    wait_for("the new file is kept under the file", || {
        store
            .load(&files.path("config.kdl"))
            .ok()
            .and_then(|kept| kept.config.cursor)
            .and_then(|cursor| cursor.size)
            .filter(|size| *size == 48)
    });
    assert!(
        store.load(&files.path("plugin.so")).is_err(),
        "the file was never gone for longer than a save, so nothing was filed for the plugin in between"
    );
}

#[test]
fn the_plugins_first_commit_after_a_config_kdl_broken_at_the_first_start_needs_no_restart_for_what_it_sets() {
    let files = Files::new();
    let store = Store::new(files.state.path());
    let kept = gnoblin_config::Config::from_json_bytes(br#"{"keyring":{"enabled":false}}"#).expect("a document");
    store
        .save(&files.path("plugin.so"), &kept)
        .expect("kept for the plugin");
    files.write("config.kdl", "input {\n    mouse {\n");
    let tap = OutputTap::new();
    let (_session, mut ends) = start_with_plugin_home(&files, &tap, Some(files.home()));
    let mut runtime = runtime(&mut ends);
    // The services role reads what the first commit saved, and the session saved nothing before this one: the keyring
    // setting it carries is in force when the role starts.
    let committed = runtime
        .commit_config_reporting(br#"{"keyring":{"enabled":true}}"#)
        .expect("the runtime commits");
    assert!(
        committed
            .notices
            .iter()
            .all(|notice| notice.kind != NoticeKind::RestartRequired),
        "{:?}",
        committed.notices
    );
}

#[test]
fn a_plugin_commit_while_config_kdl_is_broken_at_the_first_start_with_no_plugin_home_is_kept_nowhere() {
    let files = Files::new();
    files.write("config.kdl", "input {\n    mouse {\n");
    let tap = OutputTap::new();
    // No plugin was located, so there is no home for the plugin's document.
    let (_session, mut ends) =
        Session::start_privileged_configured(&["plugin-host"], |config| files.configure(config, &tap));
    let mut runtime = runtime(&mut ends);
    add_devices(&tap);
    runtime.commit_config(PLUGIN_DOCUMENT).expect("the runtime commits");
    wait_for_settings(&tap, TOUCHPAD, &[Setting::TapToClick(true)]);
    let store = Store::new(files.state.path());
    assert!(
        store.load(&files.path("config.kdl")).is_err(),
        "a plugin's commit filed under the file would be taken for the file's last good document at the next start"
    );
}

#[test]
fn a_config_kdl_deleted_when_it_says_what_the_plugin_says_files_the_document_under_the_plugin() {
    let files = Files::new();
    let store = Store::new(files.state.path());
    files.write("config.kdl", "cursor {\n    size 48\n}\n");
    let tap = OutputTap::new();
    let (_session, mut ends) = start_with_plugin_home(&files, &tap, Some(files.home()));
    let mut runtime = runtime(&mut ends);
    runtime
        .commit_config(br#"{"cursor":{"size":48}}"#)
        .expect("the runtime commits");
    wait_for("the commit is kept under the file", || {
        store.load(&files.path("config.kdl")).ok().map(|_| ())
    });

    // The document in force does not change, but it is the plugin's now, and the store has to say so: the next start, with
    // no `config.kdl`, looks it up under the plugin.
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    wait_for("the document is kept under the plugin", || {
        store.load(&files.path("plugin.so")).ok().map(|_| ())
    });
}

#[test]
fn deleting_a_config_kdl_broken_at_the_first_start_keeps_the_plugins_last_good_document_in_force() {
    let files = Files::new();
    let store = Store::new(files.state.path());
    let kept = gnoblin_config::Config::from_json_bytes(br#"{"input":{"mouse":{"speed":0.5}}}"#).expect("a document");
    store
        .save(&files.path("plugin.so"), &kept)
        .expect("kept for the plugin");
    files.write("config.kdl", "input {\n    mouse {\n");
    let tap = OutputTap::new();
    let (_session, _ends) = start_with_plugin_home(&files, &tap, Some(files.home()));
    add_devices(&tap);
    wait_for_settings(&tap, MOUSE, &[Setting::Speed(0.5)]);

    // The file never read, so the session is not a `config.kdl` session: deleting it before the plugin commits changes
    // nothing, and does not apply an empty document over the plugin's.
    fs::remove_file(files.path("config.kdl")).expect("delete the file");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(tap.device_settings(MOUSE).as_deref(), Some(&[Setting::Speed(0.5)][..]));
}
