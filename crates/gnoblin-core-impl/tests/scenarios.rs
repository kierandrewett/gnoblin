//! The scenarios that proved the linking, panic, reload and upgrade rules, as tests against the real core.
//!
//! The core is a `cdylib` that a launcher links, so each scenario runs a launcher process that loads fixture plugins into it
//! (`gnoblin-core-impl`'s `test-driver` feature) and prints `key=value` lines these tests assert on. The fixtures are real
//! plugins built with the SDK; the tests build them with nested `cargo build` invocations into their own target
//! directories, because a test of one package cannot make Cargo build another package's `cdylib`.
//!
//! What is covered: the core's SONAME, `NODELETE` and exported symbols; the launcher's single NEEDED; a plugin with the core
//! as its only NEEDED and one `gnoplugin_entry_v1` export; exactly one core mapping with a plugin loaded, and the
//! negative control that a plugin linking the implementation as a Rust library is caught; a panic in a callback and in a
//! core export contained; a reload by unique copy with a staged generation, a retire without `dlclose` and no stale call;
//! an abandoned reload; a plugin built for ABI 1.0 on a core of 1.1 and the reverse; thread affinity; and loader errors.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gnoblin_core_abi as abi;

mod support;
use support::*;

/// A directory holding a staged core, the launcher next to it, and the fixture plugins.
struct Stage {
    dir: PathBuf,
    plugin_min: PathBuf,
    /// The plugin with a poll loop of its own on `wake_fd`.
    plugin_wake: PathBuf,
    hot_v1: PathBuf,
    hot_v2: PathBuf,
    hot_bad: PathBuf,
    /// The reload plugin that starts a thread of its own, which posts to its generation and ends at the first refusal.
    hot_poster: PathBuf,
    /// The reload plugin that starts a thread that never ends.
    hot_forever: PathBuf,
    /// The reload plugin that touches a thread-local that needs `Drop` on the loading thread.
    hot_pinned: PathBuf,
    rlib_control: PathBuf,
    /// A core built as ABI 1.1 and the plugin built against it, next to the same launcher binary.
    next_dir: PathBuf,
    next_plugin_min: PathBuf,
}

fn build_stage() -> Result<Stage, String> {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("abi-stage");
    let _ = fs::remove_dir_all(&base);
    let main_target = base.join("target-main");
    // One target directory for both cores: the compositor is inside the library now, and building its dependencies twice would
    // double the disk the nested builds take. The next-minor build only recompiles the ABI crate and the core.
    let next_target = main_target.clone();
    let core_dir = base.join("core10");
    let next_dir = base.join("core11");

    // The negative control first: a plugin that links the implementation as a Rust library. Built without the driver, so it
    // does not export the test driver's symbol; the main build below overwrites the uplifted library.
    cargo_build(
        &main_target,
        &["-p", "gnoblin-core-impl", "--example", "rlib_control"],
        &[],
    )?;
    let rlib_control = copy_to(
        &main_target.join("debug/examples/librlib_control.so"),
        &base.join("control/librlib_control.so"),
    );

    // The core with the driver, the launcher, and the minimal plugin, all as ABI 1.0.
    cargo_build(
        &main_target,
        &[
            "-p",
            "gnoblin-core-impl",
            "-p",
            "gnoblin-fixture-launcher",
            "-p",
            "gnoblin-fixture-plugin-min",
            "-p",
            "gnoblin-fixture-plugin-wake",
            "--features",
            "gnoblin-core-impl/test-driver",
        ],
        &[],
    )?;
    let debug = main_target.join("debug");
    copy_to(&debug.join("libgnoblin_core_impl.so"), &core_dir.join(CORE_FILE));
    copy_to(&debug.join(LAUNCHER), &core_dir.join(LAUNCHER));
    let plugin_min = copy_to(
        &debug.join("libplugin_min.so"),
        &core_dir.join("plugins/libplugin_min.so"),
    );
    let plugin_wake = copy_to(
        &debug.join("libplugin_wake.so"),
        &core_dir.join("plugins/libplugin_wake.so"),
    );

    // The reload generations: one source, labels chosen at build time.
    let mut hot = Vec::new();
    for label in ["v1", "v2", "bad", "poster", "forever", "pinned"] {
        cargo_build(
            &main_target,
            &["-p", "gnoblin-fixture-plugin-hot"],
            &[("FIXTURE_LABEL", label)],
        )?;
        hot.push(copy_to(
            &debug.join("libplugin_hot.so"),
            &core_dir.join(format!("plugins/{label}/libplugin_hot.so")),
        ));
    }

    // A core of ABI 1.1 (one function appended to the table) and a plugin built against it. The launcher is the very same
    // file as in `core10`: the upgrade claim is that nothing but the library changed.
    cargo_build(
        &next_target,
        &[
            "-p",
            "gnoblin-core-impl",
            "-p",
            "gnoblin-fixture-plugin-min",
            "--features",
            "gnoblin-core-impl/test-driver,gnoblin-core-impl/next-minor,gnoblin-fixture-plugin-min/next-minor",
        ],
        &[],
    )?;
    let next_debug = next_target.join("debug");
    copy_to(&next_debug.join("libgnoblin_core_impl.so"), &next_dir.join(CORE_FILE));
    copy_to(&debug.join(LAUNCHER), &next_dir.join(LAUNCHER));
    let next_plugin_min = copy_to(
        &next_debug.join("libplugin_min.so"),
        &next_dir.join("plugins/libplugin_min_next.so"),
    );
    // The plugin built against 1.0, unchanged, also sits next to the 1.1 core.
    copy_to(&plugin_min, &next_dir.join("plugins/libplugin_min.so"));

    Ok(Stage {
        dir: core_dir,
        plugin_min,
        plugin_wake,
        hot_v1: hot[0].clone(),
        hot_v2: hot[1].clone(),
        hot_bad: hot[2].clone(),
        hot_poster: hot[3].clone(),
        hot_forever: hot[4].clone(),
        hot_pinned: hot[5].clone(),
        rlib_control,
        next_dir,
        next_plugin_min,
    })
}

fn stage() -> &'static Stage {
    static STAGE: OnceLock<Result<Stage, String>> = OnceLock::new();
    match STAGE.get_or_init(build_stage) {
        Ok(stage) => stage,
        Err(message) => panic!("cannot build the fixtures: {message}"),
    }
}

// ---- the core library and its callers ---------------------------------------------------------------------------------

#[test]
fn the_core_has_the_soname_nodelete_and_exports_exactly_the_listed_symbols() {
    let stage = stage();
    let core = stage.dir.join(CORE_FILE);
    let dynamic = dynamic(&core);
    assert_eq!(dynamic.soname.as_deref(), Some("libgnoblin-core.so.1"), "{dynamic:?}");
    assert!(dynamic.flags_1.contains("NODELETE"), "FLAGS_1 is {:?}", dynamic.flags_1);
    assert!(
        !dynamic.needed.iter().any(|needed| needed.contains("gnoblin")),
        "the core needs no other gnoblin library: {:?}",
        dynamic.needed
    );

    // The driver adds one export; a shipped build has exactly `exports.txt`.
    let mut expected = exports();
    expected.insert("gnoblin_test_main".to_owned());
    assert_eq!(defined_symbols(&core), expected);
    for symbol in defined_symbols(&core) {
        assert!(
            symbol.starts_with("gnoblin_"),
            "{symbol} is not in the gnoblin_ namespace"
        );
    }
}

#[test]
fn the_launcher_needs_the_core_exactly_once_and_finds_it_beside_itself() {
    let stage = stage();
    let launcher = stage.dir.join(LAUNCHER);
    let dynamic = dynamic(&launcher);
    let count = dynamic
        .needed
        .iter()
        .filter(|needed| needed.as_str() == CORE_FILE)
        .count();
    assert_eq!(count, 1, "NEEDED is {:?}", dynamic.needed);
    assert!(
        dynamic.runpath.as_deref().is_some_and(|path| path.contains("$ORIGIN")),
        "{dynamic:?}"
    );
    assert!(
        !dynamic
            .needed
            .iter()
            .any(|needed| needed.contains("gnoblin_std") || needed.contains("gnoblin-std"))
    );
    let ldd = tool("ldd", &[], &launcher);
    assert!(
        ldd.contains(&format!("{CORE_FILE} => {}", stage.dir.display())),
        "{ldd}"
    );
}

#[test]
fn a_plugin_needs_the_core_only_and_exports_one_entry_symbol() {
    let stage = stage();
    let dynamic = dynamic(&stage.plugin_min);
    assert!(dynamic.needed.iter().any(|needed| needed == CORE_FILE), "{dynamic:?}");
    assert!(
        !dynamic
            .needed
            .iter()
            .any(|needed| needed.contains("gnoblin") && needed != CORE_FILE),
        "a core-only plugin must not load anything else of ours: {:?}",
        dynamic.needed
    );
    assert_eq!(
        defined_symbols(&stage.plugin_min),
        BTreeSet::from(["gnoplugin_entry_v1".to_owned()])
    );
    let undefined = undefined_symbols(&stage.plugin_min);
    let wanted: BTreeSet<String> = undefined
        .into_iter()
        .filter(|symbol| symbol.starts_with("gnoblin_"))
        .collect();
    assert!(!wanted.is_empty(), "the plugin calls into the core");
    assert!(
        wanted.is_subset(&exports()),
        "the plugin references a gnoblin_ symbol the core does not export: {wanted:?}"
    );
}

#[test]
fn a_plugin_that_links_the_implementation_as_a_rust_library_is_caught() {
    let stage = stage();
    let defined: BTreeSet<String> = defined_symbols(&stage.rlib_control)
        .into_iter()
        .filter(|symbol| symbol.starts_with("gnoblin_"))
        .collect();
    assert!(
        exports().is_subset(&defined),
        "the control must carry its own copy of the core's exports so the check has something to catch: {defined:?}"
    );
    assert!(
        !dynamic(&stage.rlib_control)
            .needed
            .iter()
            .any(|needed| needed == CORE_FILE),
        "the control does not link the installed core: it carries a copy"
    );
}

#[test]
fn one_core_mapping_with_a_plugin_loaded() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["run"], &[&stage.plugin_min]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(
        stdout.contains("loaded label=gnoblin-fixture-plugin-min generation=1"),
        "{stdout}"
    );
    assert_eq!(num(&stdout, "maps", "core_copies"), 1, "{stdout}");
    assert_eq!(num(&stdout, "maps", "plugin_mappings"), 1, "{stdout}");
    assert!(
        stdout.contains("[plugin-min] lock.requested"),
        "the plugin's callback ran: {stdout}"
    );
    assert_eq!(num(&stdout, "plugin_stats", "registered"), 2);
    assert_eq!(num(&stdout, "plugin_stats", "calls"), 1);
    assert_eq!(num(&stdout, "plugin_stats", "drops"), 0);
    assert!(
        stderr.contains("plugin-min init (core only)"),
        "the plugin's log line went through the core: {stderr}"
    );
}

// ---- panics -----------------------------------------------------------------------------------------------------------

#[test]
fn a_panic_in_a_callback_and_in_a_core_export_is_contained_and_logged() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["panic"], &[&stage.plugin_min]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("selftest_panic rc=-2"), "{stdout}");
    assert!(
        stdout.contains("last_error=\"panic in core export selftest_panic: selftest panic inside the core export\""),
        "{stdout}"
    );
    // The panic hook the SDK installed routed the plugin's panic to the core's log, with the generation.
    assert!(
        stderr.contains("PANIC in plugin generation 1: boom from the plugin callback"),
        "{stderr}"
    );
    assert!(
        stderr.contains("panicked; contained, the next event is still delivered"),
        "{stderr}"
    );
    // The event published after the panic was still delivered.
    assert!(stdout.contains("[plugin-min] lock.requested"), "{stdout}");
    assert!(num(&stdout, "core_stats", "panics") >= 2, "{stdout}");
    assert!(stdout.contains("still_alive=true"));
}

// ---- reload -----------------------------------------------------------------------------------------------------------

#[test]
fn a_reload_by_unique_copy_swaps_generations_with_no_stale_call_and_no_dlclose() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["hot"], &[&stage.hot_v1, &stage.hot_v2, &stage.hot_bad]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");

    assert_eq!(num(&stdout, "old_before_swap", "registered"), 1);
    assert_eq!(num(&stdout, "old_before_swap", "calls"), 1);
    // The core holds two registrations for a generation of this plugin: the callback it registered and the root object's, which the
    // entry function receives. The root's is made for the generation and owned by it, which the counts below prove: they move with the
    // generations (two while one runs, four while a second is staged, two again once one is retired) and never past that.
    assert_eq!(
        num(&stdout, "core_one_generation", "registrations"),
        2,
        "a generation holds its callback and its root object: {stdout}"
    );
    assert!(stdout.contains("new_state=Staged"), "{stdout}");
    assert_eq!(
        num(&stdout, "core_two_generations", "registrations"),
        4,
        "the staged generation holds its own pair: {stdout}"
    );
    // The staged generation received nothing while the old one kept serving.
    assert_eq!(num(&stdout, "new_while_staged", "registered"), 1);
    assert_eq!(num(&stdout, "new_while_staged", "calls"), 0, "{stdout}");
    assert_eq!(num(&stdout, "old_while_new_staged", "calls"), 2);

    assert!(
        stdout.contains("retired old generation=1 removed=1 state=Retired"),
        "{stdout}"
    );
    assert_eq!(num(&stdout, "old_after_retire", "registered"), 1);
    assert_eq!(
        num(&stdout, "old_after_retire", "drops"),
        1,
        "drop_user ran for the one registration: {stdout}"
    );
    assert_eq!(
        num(&stdout, "stale_calls_into_retired", "stale_calls_into_retired"),
        0,
        "{stdout}"
    );
    assert_eq!(num(&stdout, "new_active", "calls"), 5);

    // A call into the core from the retired generation is refused and does nothing.
    assert!(stdout.contains("call_from_retired reg=0"), "{stdout}");
    assert!(
        stdout.contains("E_RETIRED: generation 1 has been retired; on_signal did nothing"),
        "{stdout}"
    );
    assert_eq!(num(&stdout, "core_stats", "stale"), 1);
    assert_eq!(num(&stdout, "core_stats", "retired"), 1);
    assert_eq!(
        num(&stdout, "core_stats", "registrations"),
        2,
        "retiring the first generation took its root object with it: only the second generation's pair is left (a root that \
         outlived its generation would make this three): {stdout}"
    );

    // Two plugin copies and one core mapped; the retired library is kept, never unloaded.
    assert_eq!(num(&stdout, "maps", "core_copies"), 1, "{stdout}");
    assert_eq!(num(&stdout, "maps", "plugin_mappings"), 2, "{stdout}");
    assert!(stdout.lines().any(|line| line == "retired_libraries=1"), "{stdout}");

    // The failed reload keeps the running generation and names the reason; its half-made registration is gone.
    assert!(stdout.contains("reload_failed kept_generation=2"), "{stdout}");
    assert!(
        stdout.contains("init failed (E_LOAD): simulated init failure (bad plugin)"),
        "{stdout}"
    );
    assert_eq!(num(&stdout, "after_failed_reload", "calls"), 6, "{stdout}");
    // The failed generation registered its callback and had its root object before it failed; both are gone.
    assert_eq!(
        num(&stdout, "core_after_failed_reload", "registrations"),
        2,
        "only the running generation's callback and root object are left: {stdout}"
    );
    // The failed generation's library is unmapped at once: nothing ever ran in it, so only the retired first generation is kept.
    assert!(stdout.lines().any(|line| line == "retired_libraries=1"), "{stdout}");
}

#[test]
fn an_abandoned_reload_drops_its_registrations_without_calling_them() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["abandon"], &[&stage.hot_v1, &stage.hot_v2]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert_eq!(num(&stdout, "new_before_abandon", "calls"), 0);
    assert_eq!(num(&stdout, "new_before_abandon", "drops"), 0);
    assert_eq!(num(&stdout, "core_two_generations", "registrations"), 4, "{stdout}");
    // The abandoned generation held two registrations, its callback and its root object, and both are removed.
    assert!(stdout.contains("abandoned removed=2 state=Retired"), "{stdout}");
    assert_eq!(
        num(&stdout, "core_after_abandon", "registrations"),
        2,
        "the abandoned generation's root object went with it: {stdout}"
    );
    assert_eq!(num(&stdout, "new_after_abandon", "calls"), 0);
    assert_eq!(
        num(&stdout, "new_after_abandon", "drops"),
        1,
        "the closure was freed: {stdout}"
    );
    assert_eq!(num(&stdout, "old_still_serving", "calls"), 2);
    assert_eq!(num(&stdout, "new_after_more_events", "calls"), 0);
}

#[test]
fn retired_generations_an_owner_still_holds_stay_mapped_and_the_count_is_bounded_visible_and_a_reload_past_the_limit_is_refused()
 {
    let stage = stage();
    // The limit is the last word of the command line, after the module.
    let output = scenario(&stage.dir, &[Path::new("retain"), &stage.hot_v1, Path::new("3")]);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("policy max_retained=3"), "{stdout}");

    // Each reload retires the previous generation and keeps its library: the count grows by one a round, and so does the
    // size of what is mapped.
    let mut previous_bytes = 0;
    for (round, retained) in [(0, 0), (1, 1), (2, 2), (3, 3)] {
        let prefix = format!("round={round} loaded");
        assert_eq!(num(&stdout, &prefix, "retained"), retained, "{stdout}");
        assert_eq!(num(&stdout, &prefix, "max"), 3);
        let bytes = num(&stdout, &prefix, "mapped_bytes");
        assert!(bytes >= previous_bytes, "the mapped size never shrinks: {stdout}");
        if retained > 0 {
            assert!(bytes > 0, "a retained library has a size: {stdout}");
        }
        previous_bytes = bytes;
    }
    assert!(
        stdout.contains("status=3 of 3 retired plugin libraries retained ("),
        "the status line names the count and the limit: {stdout}"
    );

    // The next reload is refused with a text that tells the user what to do, and the running generation serves on.
    let refused = stdout
        .lines()
        .find(|line| line.starts_with("round=4 refused"))
        .unwrap_or_else(|| panic!("round 4 was not refused:\n{stdout}"));
    assert!(
        refused.contains("3 retired plugin libraries are still mapped"),
        "{refused}"
    );
    assert!(refused.contains("the limit is 3"), "{refused}");
    assert!(refused.contains("restart gnoblin"), "{refused}");
    assert_eq!(
        num(&stdout, "serving_after_refusal", "calls"),
        1,
        "the running generation still gets its events: {stdout}"
    );
    assert!(stdout.contains("retained_after_refusal=3"), "{stdout}");
    assert_eq!(
        num(&stdout, "plugin_mappings", "plugin_mappings"),
        4,
        "the three retired copies and the running one are all still mapped: {stdout}"
    );
}

#[test]
fn a_retired_generations_library_is_unmapped_once_its_module_is_gone_and_no_thread_is_inside_it() {
    let stage = stage();
    let output = scenario(
        &stage.dir,
        &[
            Path::new("unload"),
            &stage.hot_v1,
            &stage.hot_poster,
            &stage.hot_forever,
            &stage.hot_pinned,
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    let numbers = |prefix: &str| {
        (
            num(&stdout, prefix, "retained"),
            num(&stdout, prefix, "unloaded"),
            num(&stdout, prefix, "pinned"),
            num(&stdout, prefix, "mappings"),
        )
    };
    let timer = |prefix: &str| field(&stdout, prefix, "timer").as_deref() == Some("true");

    // A module that still exists keeps its library, retired or not (retained, unloaded, pinned, mappings).
    assert_eq!(numbers("held "), (1, 0, 0, 1), "{stdout}");
    // Dropped, the library goes at the next sweep, and the list counts it as unloaded.
    assert_eq!(
        numbers("dropped "),
        (0, 1, 0, 0),
        "the library really left the address space: {stdout}"
    );
    // A generation that serves is not on the list: a sweep leaves it mapped and serving.
    assert_eq!(numbers("running "), (0, 1, 0, 1), "{stdout}");
    assert_eq!(num(&stdout, "running_serves", "calls"), 1, "{stdout}");
    assert_eq!(numbers("running_retired "), (0, 2, 0, 0), "{stdout}");

    // A thread of the plugin is inside its library: it stays, with a look on the timer, until the thread has ended. Then the
    // library is `dlclose`d and glibc keeps it: `std::thread::spawn` left a destructor on the thread that started the thread (std's
    // output-capture slot), and that thread lives. It is counted as pinned and is not looked at again.
    assert_eq!(numbers("poster_retired "), (1, 2, 0, 1), "{stdout}");
    assert!(timer("poster_retired "), "the next look is armed: {stdout}");
    assert_eq!(numbers("poster_ended "), (1, 2, 1, 1), "{stdout}");
    assert!(!timer("poster_ended "), "{stdout}");

    // A thread that never ends keeps it, and it is counted against the limit.
    assert_eq!(numbers("forever "), (2, 2, 1, 2), "{stdout}");
    assert!(timer("forever "), "{stdout}");

    // A thread-local destructor of this thread, which lives, keeps the library without any thread of the plugin: pinned. The timer
    // is still armed for the library a thread is in.
    assert_eq!(numbers("pinned "), (3, 2, 2, 3), "{stdout}");
    assert!(timer("pinned "), "{stdout}");
}

#[test]
fn the_same_path_shares_a_mapping_and_unique_copies_do_not() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["dup"], &[&stage.hot_v1]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("same_path handles_equal=true"), "{stdout}");
    assert!(stdout.contains("unique_copies handles_distinct=true"), "{stdout}");
    assert_eq!(num(&stdout, "maps", "core_copies"), 1);
}

// ---- upgrade ----------------------------------------------------------------------------------------------------------

#[test]
fn a_plugin_built_for_abi_1_0_runs_on_a_core_of_1_1_and_a_plugin_of_1_1_degrades_on_a_core_of_1_0() {
    let stage = stage();
    let table_10 = std::mem::size_of::<abi::GnoblinApi>() as i64;
    // This test binary links the ABI crate without `next-minor`, so its table is the 1.0 table.
    assert_eq!(abi::ABI_MINOR, 0);
    let plugin_10 = stage.dir.join("plugins/libplugin_min.so");

    let (on_10, stderr_10, code) = run(&stage.dir, &["upgrade"], &[&plugin_10]);
    assert_eq!(code, 0, "{on_10}\n{stderr_10}");
    assert!(on_10.contains("core_abi=1.0"), "{on_10}");
    assert_eq!(num(&on_10, "core_abi", "table_size"), table_10);
    assert_eq!(num(&on_10, "loaded", "built_minor"), 0);
    assert_eq!(num(&on_10, "plugin_stats", "calls"), 1);

    // The same plugin file, untouched, on the core that has one more function.
    let plugin_on_11 = stage.next_dir.join("plugins/libplugin_min.so");
    assert_eq!(
        fs::read(&plugin_10).unwrap(),
        fs::read(&plugin_on_11).unwrap(),
        "the plugin must not be rebuilt for the upgrade"
    );
    assert_eq!(
        fs::read(stage.dir.join(LAUNCHER)).unwrap(),
        fs::read(stage.next_dir.join(LAUNCHER)).unwrap(),
        "nor the launcher"
    );
    let (on_11, stderr_11, code) = run(&stage.next_dir, &["upgrade"], &[&plugin_on_11]);
    assert_eq!(code, 0, "{on_11}\n{stderr_11}");
    assert!(on_11.contains("core_abi=1.1"), "{on_11}");
    assert_eq!(
        num(&on_11, "core_abi", "table_size"),
        table_10 + std::mem::size_of::<usize>() as i64,
        "the table grew by one function"
    );
    assert_eq!(num(&on_11, "loaded", "built_minor"), 0);
    assert_eq!(
        num(&on_11, "plugin_stats", "calls"),
        1,
        "the old plugin still works: {on_11}"
    );

    // A plugin built against 1.1 on a core of 1.1 sees the new function; on a core of 1.0 it degrades to `None`.
    let (built_11_on_11, _, code) = run(&stage.next_dir, &["upgrade"], &[&stage.next_plugin_min]);
    assert_eq!(code, 0);
    assert_eq!(num(&built_11_on_11, "loaded", "built_minor"), 1);
    assert!(
        built_11_on_11.contains("[plugin-min] uptime_ms=Some("),
        "{built_11_on_11}"
    );
    let plugin_11_on_10 = stage.dir.join("plugins/libplugin_min_next.so");
    copy_to(&stage.next_plugin_min, &plugin_11_on_10);
    let (built_11_on_10, stderr, code) = run(&stage.dir, &["upgrade"], &[&plugin_11_on_10]);
    assert_eq!(code, 0, "{built_11_on_10}\n{stderr}");
    assert_eq!(num(&built_11_on_10, "loaded", "built_minor"), 1);
    assert!(
        built_11_on_10.contains("[plugin-min] uptime_ms=None"),
        "degrades without crashing: {built_11_on_10}"
    );
    assert_eq!(num(&built_11_on_10, "plugin_stats", "calls"), 1);
}

// ---- threads ----------------------------------------------------------------------------------------------------------

#[test]
fn plugin_thread_functions_refuse_another_thread_and_posted_work_runs_on_the_plugin_thread() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["thread"], &[&stage.plugin_min]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert_eq!(
        num(&stdout, "other_thread", "dispatch"),
        i64::from(abi::E_THREAD),
        "{stdout}"
    );
    assert_eq!(
        num(&stdout, "other_thread", "log"),
        0,
        "log is callable from any thread"
    );
    assert_eq!(
        num(&stdout, "other_thread", "post"),
        0,
        "post is callable from any thread"
    );
    assert!(stdout.contains("posted_ran_before_dispatch=false"), "{stdout}");
    assert_eq!(num(&stdout, "dispatch_returned", "dispatch_returned"), 1);
    assert!(stdout.contains("posted_ran=true"), "{stdout}");
    assert!(stderr.contains("hello from another thread"), "{stderr}");
}

#[test]
fn a_plugin_with_a_poll_loop_of_its_own_serves_posts_from_threads_on_the_wake_descriptor_and_a_retired_poster_is_refused()
 {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["wake"], &[&stage.plugin_wake]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    // Two threads posted 40 closures; the loop slept in `poll(2)` on the descriptor, called `dispatch(0)` only when it was
    // readable, ran every one of them, and found the descriptor quiet once they had run.
    assert_eq!(num(&stdout, "[plugin-wake]", "ran"), 40, "{stdout}");
    assert_eq!(num(&stdout, "[plugin-wake]", "callbacks"), 40, "{stdout}");
    assert_eq!(
        field(&stdout, "[plugin-wake]", "quiet").as_deref(),
        Some("true"),
        "{stdout}"
    );
    let wakes = num(&stdout, "[plugin-wake]", "wakes");
    assert!(
        (1..=41).contains(&wakes),
        "a wake does not repeat once it is drained: {wakes} wakes for 40 posts\n{stdout}"
    );
    // The poster outlived the generation that made it: while the generation lived any thread could ask for a descriptor, and
    // after it retired the core refused, with the kind the SDK names.
    assert!(
        stdout.contains("[plugin-wake] stale poster refused kind=Retired"),
        "{stdout}\n{stderr}"
    );
    assert!(stdout.contains("wake_done"), "{stdout}");
}

// ---- the entry function's root object ----------------------------------------------------------------------------------

#[test]
fn a_core_with_no_link_to_a_compositor_starts_the_plugin_and_its_root_object() {
    let stage = stage();
    // The launcher gives the core no tree link: a bare core. The entry function cannot attach, and the plugin starts all the same.
    let (stdout, stderr, code) = run(&stage.dir, &["hot"], &[&stage.hot_v1, &stage.hot_v2]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(
        stdout.contains("loaded label=gnoblin-fixture-plugin-hot generation=1"),
        "{stdout}"
    );
    assert_eq!(
        num(&stdout, "core_one_generation", "registrations"),
        2,
        "the root object is made on a bare core: {stdout}"
    );
}

#[test]
fn a_link_that_fails_to_open_is_the_plugins_start_error_and_not_a_bare_core() {
    let stage = stage();
    let (stdout, stderr, code) = run(&stage.dir, &["refused_link"], &[&stage.plugin_min]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(!stdout.contains("UNEXPECTED"), "{stdout}");
    assert!(
        stdout.contains("init failed (E_LOAD)") && stdout.contains("tree_attach: the compositor is not listening"),
        "the load fails with the link's own text: {stdout}"
    );
}

// ---- loader errors ----------------------------------------------------------------------------------------------------

#[test]
fn a_failed_init_names_the_reason() {
    let stage = stage();
    let (stdout, _, code) = run(&stage.dir, &["load"], &[&stage.hot_bad]);
    assert_eq!(code, 1);
    assert!(
        stdout.contains("init failed (E_LOAD): simulated init failure (bad plugin)"),
        "{stdout}"
    );
}

#[test]
fn a_library_that_is_not_a_plugin_and_a_missing_file_and_a_non_library_are_refused_with_a_reason() {
    let stage = stage();
    let core = stage.dir.join(CORE_FILE);
    let (stdout, _, code) = run(&stage.dir, &["load"], &[&core]);
    assert_eq!(code, 1);
    assert!(stdout.contains("not a gnoblin plugin"), "{stdout}");
    assert!(stdout.contains("gnoplugin_entry_v1"), "{stdout}");

    let missing = stage.dir.join("plugins/does-not-exist.so");
    let (stdout, _, code) = run(&stage.dir, &["load"], &[&missing]);
    assert_eq!(code, 1);
    assert!(
        stdout.contains("the plugin library does not exist") && stdout.contains("does-not-exist.so"),
        "{stdout}"
    );

    let text = stage.dir.join("plugins/notes.txt");
    fs::write(&text, "this is not a library\n").unwrap();
    let (stdout, _, code) = run(&stage.dir, &["load"], &[&text]);
    assert_eq!(code, 1);
    assert!(
        stdout.contains("notes.txt"),
        "the loader's own text names the file: {stdout}"
    );
}

// ---- the SDK build ----------------------------------------------------------------------------------------------------

#[test]
fn the_sdk_refuses_a_build_with_panic_abort() {
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("abi-abort-target");
    let error = cargo_build(
        &target,
        &["-p", "gnoblin-fixture-plugin-min"],
        &[("CARGO_PROFILE_DEV_PANIC", "abort")],
    )
    .expect_err("a plugin built with panic = abort must not build");
    assert!(
        error.contains("need panic = \"unwind\""),
        "the build script says why: {error}"
    );
}
