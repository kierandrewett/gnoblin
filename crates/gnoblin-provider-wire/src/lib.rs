//! The provider ABI, both ends.
//!
//! A provider is a piece of desktop policy the compositor asks for decisions: where windows go, what a portal dialog shows,
//! what the configuration means. Std implements them as ordinary Rust, and the core calls them across the C ABI, because two
//! libraries share no Rust layout. This crate is the one place that knows both directions, so a change to a vtable is a
//! change to one file and the round trip is tested without a library boundary:
//!
//! - `export_*` turns a Rust provider into a vtable and the `user` pointer it is called with, and [`register`] hands the pair to
//!   `provider_register` (std and the bundled `system-dialogs` plugin call it). Every function of the vtable is wrapped in
//!   `catch_unwind` and answers `E_PANIC` for a panic.
//! - `Foreign*` wraps a registered vtable as the Rust trait the compositor already drives ([`gnoblin_wm_api::WindowManager`],
//!   [`gnoblin_dialog_api::provider::UiProvider`]). The core calls these. A provider that panics, answers an error or sends
//!   an effect that does not decode is dropped for the rest of the session: one log line, then the null provider.
//!
//! Nothing here reads a clock, a file or the environment, and nothing logs: the owner passes a `report` function that says what
//! happened in its own log, because a log is a per-library singleton.
#![allow(unsafe_code)]

mod config;
mod ui;
mod wm;

pub use config::{ForeignConfig, Observe, export_config};
pub use ui::{ForeignUi, export_ui};
pub use wm::{ForeignWm, export_wm};

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use gnoblin_core_abi::{E_PANIC, GnoblinApi, GnoblinCtx, GnoblinDropFn};

/// Says what happened in the owner's log: one line, in the owner's words.
pub type Report = Box<dyn Fn(&str) + Send + Sync>;

/// A provider ready to be registered: the vtable, the pointer each of its functions is called with and the function that
/// frees the pointer. Registering hands all three to the core, which calls `drop_user` once.
pub struct Exported<V: 'static> {
    /// The vtable, a static.
    pub vtable: &'static V,
    /// The provider's state.
    pub user: *mut c_void,
    /// Frees `user`.
    pub drop_user: GnoblinDropFn,
}

/// Registers `provider` as the provider of `kind` on `ctx` through the core's `api`. `Ok(true)` when it is the core's now,
/// `Ok(false)` when another registrant holds the kind. `last_error` reads the core's error text for the call that failed.
///
/// # Errors
/// The core refused the provider for another reason: the text says which (`what`) and why.
pub fn register<V: 'static>(
    api: &GnoblinApi,
    ctx: GnoblinCtx,
    kind: u32,
    what: &str,
    provider: Exported<V>,
    last_error: impl FnOnce() -> String,
) -> Result<bool, String> {
    let Exported {
        vtable,
        user,
        drop_user,
    } = provider;
    // SAFETY: `vtable` is a static of the kind and `user` is the provider's state. A registration the core takes owns `user`
    // and frees it with `drop_user`; one it refuses leaves it with this function, which frees it below.
    let reg = unsafe {
        (api.provider_register)(
            ctx,
            kind,
            core::ptr::from_ref(vtable).cast::<c_void>(),
            user,
            Some(drop_user),
        )
    };
    if reg != 0 {
        return Ok(true);
    }
    // SAFETY: the core did not adopt `user`, so this is its only owner, and `drop_user` frees what `user` points at.
    unsafe { drop_user(user) };
    let text = last_error();
    if text.starts_with("E_BUSY") {
        Ok(false)
    } else {
        Err(format!("the {what} provider was not registered: {text}"))
    }
}

/// Runs `body` and answers its result, or `E_PANIC` when it panicked. Every function of an exported vtable is a `guarded` call,
/// because a panic unwinding out of an `extern "C"` function aborts the process.
pub(crate) fn guarded(body: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(E_PANIC)
}
