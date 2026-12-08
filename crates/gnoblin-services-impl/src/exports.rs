//! The symbols `libgnoblin-services.so.1` exports. Four of them; everything else is reached through the function table.
//!
//! Nothing else in the library is visible to the dynamic linker: rustc's own export list for a cdylib is its `#[no_mangle]` items, and
//! these are the only ones. `cargo xtask dist-check` compares the library's defined dynamic symbols with
//! `gnoblin-services-abi/exports.txt` and fails on any difference.
#![allow(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use gnoblin_core_abi as abi;
use gnoblin_object::Fail;
use gnoblin_services_abi::{
    ABI_MAJOR, ABI_MINOR, ABI_PATCH, GnoblinServicesApi, ServicesAbiVersionFn, ServicesGetApiFn, ServicesLastErrorFn,
    ServicesObjectApiFn,
};

use crate::error::{call, last_text};
use crate::table::API;

// The definitions below must have the signatures `gnoblin-services-abi` publishes; the compiler checks it here.
const _: ServicesAbiVersionFn = gnoblin_services_abi_version;
const _: ServicesGetApiFn = gnoblin_services_get_api;
const _: ServicesLastErrorFn = gnoblin_services_last_error;
const _: ServicesObjectApiFn = gnoblin_services_object_api;

/// `gnoblin_services_abi_version(major, minor, patch)`: the services ABI version of this library. Any pointer may be null.
///
/// # Safety
///
/// Each pointer must be null or point at a writable `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gnoblin_services_abi_version(major: *mut u32, minor: *mut u32, patch: *mut u32) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller guarantees each pointer is null or writable.
        unsafe {
            if let Some(major) = major.as_mut() {
                *major = ABI_MAJOR;
            }
            if let Some(minor) = minor.as_mut() {
                *minor = ABI_MINOR;
            }
            if let Some(patch) = patch.as_mut() {
                *patch = ABI_PATCH;
            }
        }
    }));
}

/// `gnoblin_services_get_api(want_major, built_minor, out)`: the function table.
///
/// A different major is refused with `E_ABI` and a last-error text naming both versions. A `built_minor` newer than this library's is
/// accepted: the table's `size` tells the caller which functions it has.
///
/// # Safety
///
/// `out` must be null or point at a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gnoblin_services_get_api(
    want_major: u32,
    built_minor: u32,
    out: *mut *const GnoblinServicesApi,
) -> i32 {
    call("get_api", || {
        if want_major != ABI_MAJOR {
            return Err(Fail::new(
                abi::E_ABI,
                format!(
                    "incompatible ABI: this plugin was built for gnoblin services ABI {want_major}.{built_minor}; the installed libgnoblin-services is {ABI_MAJOR}.{ABI_MINOR}"
                ),
            ));
        }
        // SAFETY: the caller guarantees `out` is null or writable.
        let out =
            unsafe { out.as_mut() }.ok_or_else(|| Fail::err("gnoblin_services_get_api: a null output pointer"))?;
        *out = &raw const API;
        Ok(abi::E_OK)
    })
}

/// `gnoblin_services_last_error(buf, cap)`: copies this thread's last services error text into `buf`, NUL terminated and truncated to
/// `cap` bytes, and returns the text's full length. Works with a null `buf` or a zero `cap` to ask only for the length.
///
/// # Safety
///
/// `buf` must be null or point at `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gnoblin_services_last_error(buf: *mut u8, cap: usize) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        let text = last_text();
        if !buf.is_null() && cap > 0 {
            let kept = text.len().min(cap - 1);
            // SAFETY: the caller guarantees `buf` is writable for `cap` bytes; `kept + 1 <= cap`, and the text is a live local that cannot
            // overlap the caller's buffer.
            unsafe {
                core::ptr::copy_nonoverlapping(text.as_ptr(), buf, kept);
                buf.add(kept).write(0);
            }
        }
        text.len()
    }))
    .unwrap_or(0)
}

/// `gnoblin_services_object_api(ctx, namespace, out)`: the table's `object_api`. The compositor's bridge calls it, which cannot name
/// `GnoblinServicesApi`, to serve the services' classes to a program plugin's generation.
///
/// # Safety
///
/// `namespace` must be readable for its length and `out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gnoblin_services_object_api(
    ctx: abi::GnoblinCtx,
    namespace: abi::GnoblinStr,
    out: *mut *const abi::GnoblinObjectApi,
) -> i32 {
    // SAFETY: the table's own function, which catches its panics, with the caller's arguments under the caller's guarantees.
    unsafe { (API.object_api)(ctx, namespace, out) }
}
