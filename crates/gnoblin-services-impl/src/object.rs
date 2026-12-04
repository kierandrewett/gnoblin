//! `gnoblin.services` through the object protocol: the classes of the catalog (`crates/gnoblin-services-abi/schema`) and how they are
//! served.
//!
//! `gnoblin-object` does the protocol; this module gives it the catalog (written by `gnoblin-sdkgen` at build time) and the hooks that tie
//! it to the core: arrange for the end of a generation, post the turn that tells listeners, record an error, log. A class is added by a
//! catalog file and an implementation, and needs no function in `GnoblinServicesApi`.
//!
//! A generation is attached the first time it makes an object: its shutdown hook is registered then, and nothing else. The hook's closure
//! owns the generation's end ([`GenerationEnd`]), so the generation's objects go whether the hook runs (the generation was replaced or
//! stopped) or the core drops it unrun (a staged generation thrown away), and each happens once.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use gnoblin_core::host::LogLevel;
use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinObjectApi};
use gnoblin_object::server::{Builder, Hooks, Library, Provider, api_table};
use gnoblin_object::{Fail, Res};

#[allow(dead_code, unused_imports, clippy::all)]
mod catalog {
    include!(concat!(env!("OUT_DIR"), "/rust-objects/services_catalog.rs"));
}

use catalog::{CATALOG, CATALOG_HASH};

thread_local! {
    /// The library's objects: one per thread, and a plugin has one thread.
    static LIB: Library = build();
}

struct ServicesLibrary;

impl Provider for ServicesLibrary {
    fn with<R>(work: impl FnOnce(&Library) -> R) -> Option<R> {
        LIB.try_with(work).ok()
    }
}

/// Runs `work` with the library on this thread, for what the library does from a turn of its own (a client's reading arrived), outside
/// a call of the protocol. `None` while the thread's library is being torn down.
pub(crate) fn with_lib<R>(work: impl FnOnce(&Library) -> R) -> Option<R> {
    LIB.try_with(work).ok()
}

/// The object protocol of `gnoblin.services`, behind `GnoblinServicesApi::object_api`.
static API: GnoblinObjectApi = api_table::<ServicesLibrary>(CATALOG_HASH);

fn build() -> Library {
    let mut builder = Builder::new(&CATALOG);
    crate::audio::register(&mut builder);
    crate::power::register(&mut builder);
    crate::privacy::register(&mut builder);
    crate::media::register(&mut builder);
    crate::notifications::register(&mut builder);
    builder.finish(Hooks {
        first_use,
        schedule,
        set_last: crate::error::set_last,
        log,
        foreign,
    })
}

/// A generation made its first object: its shutdown hook ends what the library keeps for it.
fn first_use(ctx: GnoblinCtx) -> Res<()> {
    let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
    let armed = Rc::new(Cell::new(false));
    let end = GenerationEnd {
        ctx,
        armed: Rc::clone(&armed),
    };
    // The subscription is not a guard: the hook stays registered until it runs or the generation ends.
    g.on_shutdown(move |_| drop(end)).map(drop).map_err(Fail::from)?;
    armed.set(true);
    Ok(())
}

/// The end of what the library keeps for a generation, owned by the closure of its shutdown hook: dropped when the hook runs, or when the
/// core drops the hook unrun. A registration the core refused never armed it, so it ends nothing.
struct GenerationEnd {
    ctx: GnoblinCtx,
    armed: Rc<Cell<bool>>,
}

impl Drop for GenerationEnd {
    fn drop(&mut self) {
        if !self.armed.get() {
            return;
        }
        let ctx = self.ctx;
        // This runs inside the core's call of the hook or its release of it, an `extern "C"` function: a panic must not cross it.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            crate::audio::forget(ctx);
            crate::power::forget(ctx);
            crate::privacy::forget(ctx);
            crate::media::forget(ctx);
            crate::notifications::forget(ctx);
            let _ = with_lib(|lib| lib.retire(ctx));
        }));
    }
}

/// Posts the turn that tells the listeners what the library queued.
fn schedule(ctx: GnoblinCtx) {
    let Ok(g) = gnoblin_core::private::gnoblin_for(ctx) else {
        return;
    };
    let _ = g.poster().post(move |_g| {
        let _ = with_lib(|lib| lib.flush(ctx));
    });
}

fn log(ctx: GnoblinCtx, level: u32, message: &str) {
    if let Ok(g) = gnoblin_core::private::gnoblin_for(ctx) {
        let level = match level {
            level if level <= abi::LOG_ERROR => LogLevel::CoreError,
            abi::LOG_NOTICE => LogLevel::Notice,
            _ => LogLevel::Warn,
        };
        g.log_at(level, &format!("gnoblin-services: {message}"));
    }
}

/// No class of `gnoblin.services` extends a class of another namespace yet, so the library never reaches another library's table.
fn foreign(_ctx: GnoblinCtx, namespace: &str) -> Res<gnoblin_object::client::Api> {
    Err(Fail::no_such(format!(
        "no class of gnoblin.services extends a class of `{namespace}`"
    )))
}

/// `object_api(ctx, namespace, out)`: the table of `gnoblin.services`. The generation is attached when it makes its first object, not
/// here.
pub(crate) unsafe extern "C" fn object_api(
    _ctx: GnoblinCtx,
    namespace: abi::GnoblinStr,
    out: *mut *const GnoblinObjectApi,
) -> i32 {
    crate::error::call("object_api", || {
        // SAFETY: the table's contract passes `namespace` as readable UTF-8 for the call.
        let bytes = unsafe { namespace_bytes(&namespace) };
        let namespace =
            core::str::from_utf8(bytes).map_err(|_| Fail::type_error("object_api: a namespace that is not UTF-8"))?;
        if namespace != CATALOG.namespace {
            return Err(Fail::no_such(format!(
                "libgnoblin-services serves `{}`, not `{namespace}`",
                CATALOG.namespace
            )));
        }
        // SAFETY: the table's contract passes `out` as null or writable.
        let out = unsafe { out.as_mut() }.ok_or_else(|| Fail::err("object_api: a null output pointer"))?;
        *out = &raw const API;
        Ok(abi::E_OK)
    })
}

/// The bytes of a borrowed string: none for a null pointer or a zero length.
///
/// # Safety
///
/// `text.ptr` must be null or readable for `text.len` bytes for the life of the borrow.
unsafe fn namespace_bytes(text: &abi::GnoblinStr) -> &[u8] {
    if text.ptr.is_null() || text.len == 0 {
        return &[];
    }
    // SAFETY: forwarded from the caller.
    unsafe { core::slice::from_raw_parts(text.ptr, text.len) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two-way completeness: every class and member of the catalog has an implementation, and every implementation names a member of
    /// the catalog.
    #[test]
    fn the_catalog_and_the_implementation_cover_each_other() {
        let problems = LIB.with(Library::problems);
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn the_table_carries_the_catalog_hash_and_serves_only_its_namespace() {
        assert_eq!(API.catalog_hash, CATALOG_HASH);
        assert_ne!(CATALOG_HASH, 0);
        assert_eq!(CATALOG.namespace, gnoblin_services_abi::NAMESPACE);
        let mut out: *const GnoblinObjectApi = core::ptr::null();
        // SAFETY: the name is borrowed for the call and `out` is a live local.
        let code = unsafe { object_api(1, abi::GnoblinStr::borrowed("gnoblin.std"), &raw mut out) };
        assert_eq!(code, abi::E_NO_SUCH_MEMBER);
        assert!(out.is_null());
        assert!(crate::error::last_text().contains("serves `gnoblin.services`, not `gnoblin.std`"));
        // SAFETY: as above.
        let code = unsafe { object_api(1, abi::GnoblinStr::borrowed("gnoblin.services"), &raw mut out) };
        assert_eq!(code, abi::E_OK);
        assert!(core::ptr::eq(out, &raw const API));
    }
}
