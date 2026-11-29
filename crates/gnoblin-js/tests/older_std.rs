//! A shell of this engine over a `libgnoblin-std` built before the table's last function, `begin_desktop`: the engine calls it when
//! the entry has loaded, and a table without it is not a reason to fail the load (`contributing/abi-compatibility.md`, "Adding a
//! function to a table"). The older library is this one with the `size` of its table set back to where `begin_desktop` starts, which is
//! all a client reads to know whether a function is there.

// The older table is a copy of the library's own with its `size` lowered: reading and writing it needs raw pointers.
#![allow(unsafe_code)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use gnoblin_js::JsShell;
use gnoblin_std_dyn::{GetApiFn, StdLib};
use gnoblin_tree_client::tree_mirror::MirrorValue;

mod common;
use common::native::NativeCore;
use common::{FakeCompositor, ROOT, timed_config};

/// The size of the std table before `begin_desktop` was appended (ABI 1.0, `contributing/abi-compatibility.md`).
const BEFORE_BEGIN_DESKTOP: u32 = 1008;
/// The size of the table this library has, with `begin_desktop` its last function.
const WITH_BEGIN_DESKTOP: u32 = 1016;

/// `gnoblin_std_get_api` with the table's out pointer as bytes.
type RawGetApi = unsafe extern "C" fn(want_major: u32, built_minor: u32, out: *mut *const u8) -> i32;

/// The library's `gnoblin_std_get_api`, answering a copy of its table that ends before `begin_desktop`.
unsafe extern "C" fn older_get_api(want_major: u32, built_minor: u32, out: *mut *const u8) -> i32 {
    // The copy lives as long as the process, as the library's own static table does: the call layer keeps a reference to it.
    static OLDER: OnceLock<Box<[u64]>> = OnceLock::new();
    // SAFETY: the same function; only the pointee type of the out pointer is named differently, and it is a pointer either way.
    let real =
        unsafe { std::mem::transmute::<*const (), RawGetApi>(gnoblin_std_impl::gnoblin_std_get_api as *const ()) };
    let mut table: *const u8 = std::ptr::null();
    // SAFETY: `table` is a live local the library writes one pointer to.
    let code = unsafe { real(want_major, built_minor, &raw mut table) };
    if code < 0 {
        return code;
    }
    let older = OLDER.get_or_init(|| {
        // SAFETY: on success the library wrote a pointer to its static table, which begins with its `size: u32`.
        let size = unsafe { table.cast::<u32>().read() };
        assert_eq!(
            size, WITH_BEGIN_DESKTOP,
            "begin_desktop is the last function of the table"
        );
        let mut words = vec![0_u64; (size as usize).div_ceil(8)].into_boxed_slice();
        // SAFETY: the table is `size` bytes long, and `words` holds at least as many, aligned for every field of the table.
        unsafe { std::ptr::copy_nonoverlapping(table, words.as_mut_ptr().cast::<u8>(), size as usize) };
        // SAFETY: the copy begins with the table's `size: u32`, and it is aligned for it.
        unsafe { words.as_mut_ptr().cast::<u32>().write(BEFORE_BEGIN_DESKTOP) };
        words
    });
    // SAFETY: the caller passes a writable out pointer, as the contract of `gnoblin_std_get_api` says.
    unsafe { *out = older.as_ptr().cast::<u8>() };
    code
}

#[test]
fn a_shell_over_a_std_library_without_begin_desktop_loads_and_its_first_turn_begins_the_desktop() {
    let comp = FakeCompositor::new();
    comp.add_node(
        2,
        ROOT,
        "screen",
        vec![
            ("width", MirrorValue::Double(1000.0)),
            ("height", MirrorValue::Double(800.0)),
            ("primary", MirrorValue::Bool(true)),
        ],
    );
    let dir = tempfile::tempdir().expect("a temp dir");
    let root = fs::canonicalize(dir.path()).expect("the temp dir exists");
    fs::write(
        root.join("shell.ts"),
        "import { Workspace } from \"gnoblin-std\";\n(globalThis as any).Workspace = Workspace;\n",
    )
    .expect("shell.ts is written");
    let (mut config, clock) = timed_config(&root);
    let core = NativeCore::new(&comp, Arc::new(clock));
    // SAFETY: `older_get_api` has the signature of `GetApiFn` up to the pointee type of its out pointer.
    let get_api = unsafe { std::mem::transmute::<RawGetApi, GetApiFn>(older_get_api) };
    core.embedded().install_std(
        StdLib::from_entry_points(get_api, gnoblin_std_impl::gnoblin_std_last_error)
            .expect("an older std library of this ABI"),
    );
    core.configure(&mut config);
    let mut shell = JsShell::new(core.link(), config).expect("the shell boots over the core");
    let diagnostics = shell
        .load_entry(Path::new("shell.ts"))
        .expect("the entry loads though the library has no begin_desktop");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    for _ in 0..3 {
        let diagnostics = shell.frame().expect("a frame").diagnostics;
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        core.dispatch(&shell);
    }
    assert_eq!(
        shell
            .eval("gnoblin.workspaces.list.map((w) => w.id).join()")
            .expect("the script runs")
            .as_deref(),
        Some("desktop"),
        "the library's first turn began the desktop the engine could not"
    );
}
