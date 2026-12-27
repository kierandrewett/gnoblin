//! The typed classes of `gnoblin.services`, and the one way to them: [`ObjectsServicesExt::services`].
//!
//! The classes are rendered by `gnoblin-sdkgen` from the catalog (`crates/gnoblin-services-abi/schema`) into
//! `generated/services_api.rs` (`cargo xtask sdk-render`), over the client of the object protocol. A class added to the catalog is a class here with no change to this file, and
//! each module of the catalog is a module here too (`power`), which holds that module's classes.
//!
//! The library's table is asked for once per generation: the first `services()` of a generation finds the table
//! (`gnoblin_services_get_api`, which refuses another ABI major), asks it for the protocol of the namespace, and keeps the handle the
//! classes are made from.
#![allow(unsafe_code)]

use std::cell::RefCell;

use crate::abi::{self as abi, GnoblinCtx, GnoblinObjectApi, GnoblinStr};
use crate::object::Fail;
use crate::object::client::Api;
#[cfg(not(feature = "program"))]
use crate::services_abi::{ABI_MAJOR, ABI_MINOR, GnoblinServicesApi};
use crate::services_abi::{NAMESPACE, SONAME};

use super::sys;

#[allow(dead_code, missing_docs, clippy::all)]
mod generated_api {
    include!("../generated/services_api.rs");
}

pub use generated_api::*;

thread_local! {
    /// The handle made last on this thread, with the generation it is for: a plugin opens the classes once.
    static OPENED: RefCell<Option<(GnoblinCtx, Objects)>> = const { RefCell::new(None) };
}

/// The text of the library's last failure on this thread.
fn last_error_text() -> String {
    // SAFETY: with a null buffer and zero capacity `gnoblin_services_last_error` only returns the length.
    let len = unsafe { sys::gnoblin_services_last_error(core::ptr::null_mut(), 0) };
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u8; len + 1];
    // SAFETY: `buf` is writable for `len + 1` bytes.
    let written = unsafe { sys::gnoblin_services_last_error(buf.as_mut_ptr(), buf.len()) };
    buf.truncate(written.min(len));
    String::from_utf8_lossy(&buf).into_owned()
}

/// `object_api` of the library's table: the object protocol of a namespace.
type ObjectApiFn = unsafe extern "C" fn(GnoblinCtx, GnoblinStr, *mut *const GnoblinObjectApi) -> i32;

/// The library's `object_api`, from its function table checked against this SDK.
#[cfg(not(feature = "program"))]
fn object_api() -> crate::Result<ObjectApiFn> {
    let mut table: *const GnoblinServicesApi = core::ptr::null();
    // SAFETY: `gnoblin_services_get_api` writes one pointer through the pointer it is given, a live local.
    let code = unsafe { sys::gnoblin_services_get_api(ABI_MAJOR, ABI_MINOR, &raw mut table) };
    if code < 0 {
        return Err(Fail::new(code, last_error_text()));
    }
    // SAFETY: on success the library wrote a pointer to its static table, which is never unmapped (the library is linked with
    // `-z nodelete`).
    let api = unsafe { table.as_ref() }
        .ok_or_else(|| Fail::new(abi::E_ABI, format!("{SONAME} returned no function table")))?;
    if (api.size as usize) < size_of::<GnoblinServicesApi>() {
        return Err(Fail::new(
            abi::E_UNSUPPORTED,
            format!(
                "the installed {SONAME} is older than this SDK: its table is {} bytes and the SDK needs {}",
                api.size,
                size_of::<GnoblinServicesApi>()
            ),
        ));
    }
    Ok(api.object_api)
}

/// In a program plugin the bridge serves the object table, and the compositor attaches the library to the generation with it.
#[cfg(feature = "program")]
fn object_api() -> crate::Result<ObjectApiFn> {
    Ok(sys::program_object_api)
}

/// The typed classes of `gnoblin.services` for the generation `ctx`. Asked again for the same generation, it gives the handle it made
/// before, so the ids of the classes are looked up once.
fn objects_for(ctx: GnoblinCtx) -> crate::Result<Objects> {
    if let Some(objects) = OPENED.with(|opened| {
        opened
            .borrow()
            .as_ref()
            .filter(|(for_ctx, _)| *for_ctx == ctx)
            .map(|(_, objects)| objects.clone())
    }) {
        return Ok(objects);
    }
    let object_api = object_api()?;
    let mut raw: *const GnoblinObjectApi = core::ptr::null();
    // SAFETY: `raw` is a live local the library writes, and the name is borrowed for the call.
    let code = unsafe { object_api(ctx, abi::GnoblinStr::borrowed(NAMESPACE), &raw mut raw) };
    if code != abi::E_OK {
        return Err(Fail::new(code, last_error_text()));
    }
    // SAFETY: the table the library returns is static.
    let raw = unsafe { raw.as_ref() }.ok_or_else(|| Fail::new(abi::E_ABI, format!("{SONAME} gave no object table")))?;
    let objects = Objects::new(Api::new(raw, ctx, last_error_text));
    OPENED.with(|opened| *opened.borrow_mut() = Some((ctx, objects.clone())));
    Ok(objects)
}

/// The typed classes of `gnoblin.services` from the core's: `let services = g.objects()?.services()?;` gives the handle the classes are
/// made from (`Power::get(&services)?`). `use gnoblin::services::prelude::*` brings it in.
pub trait ObjectsServicesExt {
    /// The typed classes of `gnoblin.services` for the generation these core classes are for.
    ///
    /// # Errors
    ///
    /// The installed services library is of another ABI major or older than this SDK (the text names both), or the generation has
    /// retired.
    fn services(&self) -> crate::Result<Objects>;
}

impl ObjectsServicesExt for crate::objects::Objects {
    fn services(&self) -> crate::Result<Objects> {
        objects_for(self.api().ctx())
    }
}

/// The ABI version of the installed services library, as `(major, minor, patch)`.
pub(crate) fn installed_abi() -> (u32, u32, u32) {
    let (mut major, mut minor, mut patch) = (0, 0, 0);
    // SAFETY: `gnoblin_services_abi_version` writes three `u32`s through the pointers it is given; they are live locals.
    unsafe { sys::gnoblin_services_abi_version(&mut major, &mut minor, &mut patch) };
    (major, minor, patch)
}
