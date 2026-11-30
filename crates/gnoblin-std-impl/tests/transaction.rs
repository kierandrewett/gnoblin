#![allow(unsafe_code)]
//! A transition's stage belongs to its generation, over the C table, the real core and the fake compositor: while a reload has two
//! generations open, and after a generation retired with a transition still staging, one generation's stage neither holds the other's
//! writes nor refuses its calls.

use std::sync::{Mutex, MutexGuard, PoisonError};

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinStr};
use gnoblin_core_impl::host::{self, AttachMode, TreeLinkProvider};
use gnoblin_std_abi::{
    ABI_MAJOR, ABI_MINOR, GnoblinStdApi, GnoblinStdProp, GnoblinStdTransitionOptions, STD_EASING_EASE_OUT,
    STD_PROP_NUMBER,
};
use gnoblin_testkit::compositor::FakeCompositor;
use gnoblin_tree_client::tree_mirror::{LinkError, TreeLink};

/// The window every test writes.
const WINDOW: u64 = 3;

/// The core's registry is one per process, so the tests of this file take turns.
fn process_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the core opens when a generation attaches: a clone of the fake compositor.
struct Provider(FakeCompositor);

impl TreeLinkProvider for Provider {
    fn open(&self, _mode: AttachMode) -> Result<Box<dyn TreeLink>, LinkError> {
        Ok(Box::new(self.0.clone()))
    }
}

/// A fresh session over a desktop with one window.
fn session() -> FakeCompositor {
    host::reset_session();
    let comp = FakeCompositor::new();
    comp.add_desktop(800.0, 600.0);
    comp.add_window(WINDOW, "win1", "foot");
    host::set_tree_link_provider(Box::new(Provider(comp.clone())));
    comp
}

/// The std library's last error on this thread.
fn last_error() -> String {
    // SAFETY: with a null buffer and zero capacity the call only returns the length.
    let len = unsafe { gnoblin_std_impl::gnoblin_std_last_error(std::ptr::null_mut(), 0) };
    let mut buf = vec![0_u8; len + 1];
    // SAFETY: `buf` is writable for `len + 1` bytes.
    let written = unsafe { gnoblin_std_impl::gnoblin_std_last_error(buf.as_mut_ptr(), buf.len()) };
    buf.truncate(written.min(len));
    String::from_utf8_lossy(&buf).into_owned()
}

/// The library's table.
fn table() -> &'static GnoblinStdApi {
    let mut table: *const GnoblinStdApi = std::ptr::null();
    // SAFETY: `table` is a live local the library writes.
    let code = unsafe { gnoblin_std_impl::gnoblin_std_get_api(ABI_MAJOR, ABI_MINOR, &raw mut table) };
    assert_eq!(code, abi::E_OK);
    // SAFETY: the library's table is static.
    unsafe { &*table }
}

/// `transition_begin` of a quarter of a second along `ease-out`.
fn begin(api: &GnoblinStdApi, ctx: GnoblinCtx) -> i32 {
    let options = GnoblinStdTransitionOptions {
        size: size_of::<GnoblinStdTransitionOptions>() as u32,
        autoplay: 1,
        easing: STD_EASING_EASE_OUT,
        reserved: 0,
        duration_ms: 250.0,
        delay_ms: 0.0,
    };
    // SAFETY: `options` is a readable struct for the call.
    unsafe { (api.transition_begin)(ctx, &raw const options) }
}

fn abort(api: &GnoblinStdApi, ctx: GnoblinCtx) -> i32 {
    // SAFETY: the call takes only the context.
    unsafe { (api.transition_abort)(ctx) }
}

fn commit(api: &GnoblinStdApi, ctx: GnoblinCtx) -> i32 {
    let mut made = 0;
    // SAFETY: `made` is a writable handle.
    unsafe { (api.transition_commit)(ctx, &raw mut made) }
}

/// `transition_set` of the window's opacity.
fn set_opacity(api: &GnoblinStdApi, ctx: GnoblinCtx, value: f64) -> i32 {
    let prop = GnoblinStdProp {
        size: size_of::<GnoblinStdProp>() as u32,
        kind: STD_PROP_NUMBER,
        a: value,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        text: GnoblinStr::EMPTY,
        node: 0,
    };
    let key = "opacity";
    // SAFETY: `key` is `key.len()` readable bytes and `prop` a readable struct, for the call.
    unsafe { (api.transition_set)(ctx, WINDOW, key.as_ptr(), key.len(), &raw const prop) }
}

/// The window's opacity as the compositor holds it once `ctx` has run its turns.
fn opacity(comp: &FakeCompositor, ctx: GnoblinCtx) -> f64 {
    for _ in 0..6 {
        // SAFETY: the core's table is static and `dispatch` takes plain values.
        unsafe { (host::api().dispatch)(ctx, 0) };
    }
    comp.number(WINDOW, "opacity")
}

#[test]
fn a_generation_staged_during_a_reload_begins_a_transition_while_the_serving_one_stages() {
    let _lock = process_lock();
    let _comp = session();
    let api = table();
    let serving = host::open_generation("serving", abi::LANG_NATIVE).expect("a generation opens");
    assert_eq!(begin(api, serving), abi::E_OK, "{}", last_error());
    // The new generation's `init` runs while the old one still serves: its transition is its own.
    let staged = host::stage_generation("staged", abi::LANG_NATIVE);
    assert_eq!(
        begin(api, staged),
        abi::E_OK,
        "the staged generation was refused because the serving one stages: {}",
        last_error()
    );
    // A second begin in one generation is still refused, with the same words.
    assert_eq!(begin(api, staged), abi::E_BUSY);
    assert!(
        last_error().contains(
            "gnoblin.requestTransition: was called inside a requestTransition callback; stage every change in the outer callback instead"
        ),
        "{}",
        last_error()
    );
    assert_eq!(abort(api, staged), abi::E_OK, "{}", last_error());
    assert_eq!(abort(api, serving), abi::E_OK, "{}", last_error());
    host::close_generation(staged);
    host::close_generation(serving);
    host::reset_session();
}

#[test]
fn a_transition_left_staging_by_a_retired_generation_holds_nothing_of_the_next() {
    let _lock = process_lock();
    let comp = session();
    let api = table();
    let old = host::open_generation("old", abi::LANG_NATIVE).expect("a generation opens");
    assert_eq!(begin(api, old), abi::E_OK, "{}", last_error());
    // The generation retires without committing or aborting.
    host::close_generation(old);
    let new = host::open_generation("new", abi::LANG_NATIVE).expect("a generation opens");
    // A plain write of the new generation reaches the tree: the old generation's stage does not hold it.
    assert_eq!(set_opacity(api, new, 0.5), abi::E_OK, "{}", last_error());
    assert_eq!(
        opacity(&comp, new),
        0.5,
        "the write went into the retired generation's stage"
    );
    // The new generation begins a transition of its own, holds its write until the commit, and commits it.
    assert_eq!(begin(api, new), abi::E_OK, "{}", last_error());
    assert_eq!(set_opacity(api, new, 0.25), abi::E_OK, "{}", last_error());
    assert_eq!(opacity(&comp, new), 0.5, "a staged write is held until the commit");
    assert_eq!(commit(api, new), abi::E_OK, "{}", last_error());
    assert_eq!(opacity(&comp, new), 0.25);
    host::close_generation(new);
    host::reset_session();
}
