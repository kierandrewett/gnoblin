//! A native plugin started from an install prefix the dynamic loader does not search (`/usr/local`, `/opt`, a home directory).
//!
//! The launcher finds the core through its run path (`$ORIGIN/../lib`), but a plugin is a library the core `dlopen`s, and the loader
//! does not use the launcher's run path for the dependencies of a `dlopen`ed library. A plugin that links std records
//! `NEEDED libgnoblin-std.so.1` and no run path, so before the host opened std beside the core for it, such a plugin was refused with
//! `libgnoblin-std.so.1: cannot open shared object file` unless `LD_LIBRARY_PATH` named the prefix. Each test lays out a private
//! prefix as an install does (`bin/gnoblin`, `lib/libgnoblin-core.so.1`, and `lib/libgnoblin-std.so.1` when std is installed),
//! starts the copy of the launcher in it with no `LD_LIBRARY_PATH` (the `Home` of these tests clears it), and asserts what the
//! session does and what the process maps:
//!
//! - a std plugin runs, on the std library of the prefix;
//! - a plugin that needs the core only runs, and adds no std of its own: when std is installed the process maps it once, the
//!   plugin host's (it opens std beside the core for the model every plugin shares), from the prefix;
//! - a std plugin on a prefix with no std is refused with a message that says std is missing and where it looked, and the
//!   compositor runs on.
//!
//! Needs `cargo xtask stage` first (the libraries copied are the staged ones), as the other session suites do.

mod support;
use std::fs;
use std::path::{Path, PathBuf};

use support::native_plugin::*;

/// A prefix laid out as an install is, with real files in `lib` (not links into the build tree, so nothing resolves outside it).
struct Install {
    directory: tempfile::TempDir,
}

impl Install {
    fn new(with_std: bool) -> Self {
        Self::with_libraries(if with_std { &["libgnoblin-std.so.1"] } else { &[] })
    }

    /// A prefix with the core and the staged `libraries` (`libgnoblin-std.so.1`, `libgnoblin-services.so.1`) in `lib`.
    fn with_libraries(libraries: &[&str]) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("gnoblin-plugin-prefix-")
            .tempdir_in(fs::canonicalize(std::env::temp_dir()).expect("the temporary directory resolves"))
            .expect("a temporary directory");
        let root = directory.path();
        fs::create_dir_all(root.join("bin")).expect("bin");
        fs::create_dir_all(root.join("lib")).expect("lib");
        fs::copy(BIN, root.join("bin/gnoblin")).expect("a copy of the binary");
        let built = Path::new(BIN).parent().expect("the binary's directory");
        for name in std::iter::once("libgnoblin-core.so.1").chain(libraries.iter().copied()) {
            fs::copy(built.join(name), root.join("lib").join(name))
                .unwrap_or_else(|error| panic!("{name}: {error} (run `cargo xtask stage` first)"));
        }
        Self { directory }
    }

    fn lib(&self) -> PathBuf {
        self.directory.path().join("lib")
    }

    /// Starts the compositor role of the installed launcher with `plugin`, which lives outside the prefix as a user's does
    /// (`~/.config/gnoblin/plugin.so`). Nothing names the prefix to the loader.
    fn start(&self, plugin: &Path) -> Gnoblin {
        let launch = Launch::compositor(&[])
            .with_plugin(plugin)
            .with_binary(self.directory.path().join("bin/gnoblin"));
        Gnoblin::launch(Home::new(), launch)
    }
}

/// The files of ours (`libgnoblin-*`) the process maps, by path.
fn ours(session: &Gnoblin) -> Vec<String> {
    session
        .mapped_files()
        .into_iter()
        .filter(|path| path.rsplit('/').next().unwrap_or(path).starts_with("libgnoblin"))
        .collect()
}

fn is_std(path: &str) -> bool {
    path.rsplit('/').next().unwrap_or(path).starts_with("libgnoblin-std")
}

fn wait_serving_plugin(session: &mut Gnoblin) {
    session.wait_plugin_runs();
}

/// Whether the dynamic loader of this machine finds std on its own, as it does on a machine with gnoblin-std installed under
/// `/usr`: the case of a prefix with no std cannot be made there.
fn loader_finds_std() -> bool {
    std::process::Command::new("ldconfig")
        .arg("-p")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("libgnoblin-std.so.1"))
}

#[test]
fn a_std_plugin_runs_from_a_prefix_the_loader_does_not_search_on_the_std_beside_the_core() {
    let install = Install::new(true);
    let mut session = install.start(&std_plugins().prelude);
    wait_serving_plugin(&mut session);

    let mapped = ours(&session);
    let stds: Vec<&String> = mapped.iter().filter(|path| is_std(path)).collect();
    assert_eq!(stds.len(), 1, "one std mapping: {mapped:#?}");
    for path in &mapped {
        assert!(
            Path::new(path).starts_with(install.lib()),
            "{path} is mapped from outside the prefix's lib ({})",
            install.lib().display()
        );
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
    assert!(
        session.log_text().contains("opened for a plugin that links std"),
        "the host says it opened std for the plugin:\n{}",
        session.log_text()
    );
}

/// The services library is found the way std is: a plugin that reads services (example 40, which links the core and the services
/// library and no std) records `NEEDED libgnoblin-services.so.1` and no run path, and runs from a prefix the loader does not search on
/// the services library beside the core.
#[test]
fn a_services_plugin_runs_from_a_prefix_the_loader_does_not_search_on_the_services_library_beside_the_core() {
    let install = Install::with_libraries(&["libgnoblin-services.so.1"]);
    let mut session = install.start(&services_plugins().battery);
    wait_serving_plugin(&mut session);

    let mapped = ours(&session);
    let services: Vec<&String> = mapped
        .iter()
        .filter(|path| {
            path.rsplit('/')
                .next()
                .unwrap_or(path)
                .starts_with("libgnoblin-services")
        })
        .collect();
    assert_eq!(services.len(), 1, "one services mapping: {mapped:#?}");
    for path in &mapped {
        assert!(
            Path::new(path).starts_with(install.lib()),
            "{path} is mapped from outside the prefix's lib ({})",
            install.lib().display()
        );
    }
    assert!(mapped.iter().all(|path| !is_std(path)), "no std: {mapped:#?}");
    assert!(session.exited().is_none(), "{}", session.log_text());
    assert!(
        session.log_text().contains("opened for a plugin that links services"),
        "the host says it opened the services library for the plugin:\n{}",
        session.log_text()
    );
}

#[test]
fn a_core_only_plugin_runs_from_the_same_prefix_and_adds_no_std_of_its_own_though_std_is_installed() {
    let install = Install::new(true);
    assert!(install.lib().join("libgnoblin-std.so.1").exists());
    let mut session = install.start(&plugins().minimal);
    wait_serving_plugin(&mut session);

    // The plugin host opens the prefix's std for the model every plugin shares; the core-only plugin maps no second copy.
    let mapped = ours(&session);
    assert!(!mapped.is_empty(), "the process maps the core");
    let stds: Vec<&String> = mapped.iter().filter(|path| is_std(path)).collect();
    assert!(
        stds.len() == 1 && Path::new(stds[0]).starts_with(install.lib()),
        "one std mapping, the host's, from the prefix: {mapped:#?}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_core_only_plugin_runs_on_a_prefix_with_no_std_and_names_no_std() {
    let install = Install::new(false);
    assert!(!install.lib().join("libgnoblin-std.so.1").exists());
    support::elf::assert_plugin_dependencies(&plugins().minimal, false);
    let mut session = install.start(&plugins().minimal);
    wait_serving_plugin(&mut session);

    assert!(
        !ours(&session).iter().any(|path| is_std(path)),
        "no std is mapped: {:#?}",
        session.mapped_files()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_std_plugin_on_a_prefix_with_no_std_is_refused_by_name_and_the_compositor_runs_on() {
    if loader_finds_std() {
        eprintln!(
            "skipped: this machine's loader finds libgnoblin-std.so.1 itself, so there is no way to leave std out"
        );
        return;
    }
    let install = Install::new(false);
    let mut session = install.start(&std_plugins().prelude);
    session.wait_serving();
    let refusal = session.wait_log("the host refuses the plugin and says std is missing", |line| {
        line.contains("this plugin uses gnoblin-std")
    });
    assert!(
        refusal.text.contains("`libgnoblin-std.so.1` is not installed")
            && refusal.text.contains(&install.lib().display().to_string())
            && refusal.text.contains("Install gnoblin-std"),
        "the refusal names the library, where it looked and what to do: {}",
        refusal.text
    );
    assert!(
        !refusal.text.contains("cannot open shared object file"),
        "the loader's words are replaced by an explanation: {}",
        refusal.text
    );
    assert!(
        !ours(&session).iter().any(|path| is_std(path)),
        "no std is mapped: {:#?}",
        session.mapped_files()
    );
    assert!(
        session.exited().is_none(),
        "the session runs on without the plugin:\n{}",
        session.log_text()
    );
}
