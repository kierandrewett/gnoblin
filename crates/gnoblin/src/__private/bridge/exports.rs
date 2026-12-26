//! What the SDK's `sys` layers call in a program, in place of the libraries' exports.
//!
//! `gnoblin-core` built with its `program` feature takes [`gnoblin_get_api`] and the rest from here instead of the installed
//! `libgnoblin-core`; `gnoblin-std` and `gnoblin-services` take [`library_object_api`] and [`library_last_error`] instead of their
//! libraries' `gnoblin_std_object_api` and `gnoblin_services_object_api`. They are ordinary Rust functions with the C signatures, not
//! symbols: the program links no library of Gnoblin's and defines none of their names.
#![allow(unsafe_code)]

use crate::abi::{self as abi, GnoblinApi, GnoblinCtx, GnoblinObjectApi, GnoblinStr};

use crate::bridge::client::{self, refuse};
use crate::bridge::table::{guard, open_namespace, put};

/// `gnoblin_abi_version`: the ABI of the compositor the program is connected to, or this SDK's before it is connected.
///
/// # Safety
///
/// Each pointer is null or writable.
pub unsafe extern "C" fn gnoblin_abi_version(major: *mut u32, minor: *mut u32, patch: *mut u32) {
    let host_minor = client::shared().map_or(abi::ABI_MINOR, |shared| shared.abi_minor);
    // SAFETY: the caller passes null or writable pointers.
    unsafe {
        if let Some(major) = major.as_mut() {
            *major = abi::ABI_MAJOR;
        }
        if let Some(minor) = minor.as_mut() {
            *minor = host_minor;
        }
        if let Some(patch) = patch.as_mut() {
            *patch = 0;
        }
    }
}

/// `gnoblin_get_api`: the table served over the bridge.
///
/// # Safety
///
/// `out` is writable.
pub unsafe extern "C" fn gnoblin_get_api(want_major: u32, built_minor: u32, out: *mut *const GnoblinApi) -> i32 {
    guard(abi::E_PANIC, "gnoblin_get_api", || {
        if want_major != abi::ABI_MAJOR {
            return refuse(
                abi::E_ABI,
                format!(
                    "incompatible ABI: this program was built for gnoblin ABI {want_major}.{built_minor}; its bridge serves {}",
                    abi::ABI_MAJOR
                ),
            );
        }
        let Some(shared) = client::shared() else {
            return refuse(
                abi::E_LOAD,
                "the program is not connected to the compositor: a program plugin is started by Gnoblin from a block of config.kdl",
            );
        };
        // SAFETY: the caller passes a writable pointer; the table lives in the connection's `static`.
        unsafe { put(out, core::ptr::from_ref(&shared.api)) }
    })
}

/// `gnoblin_last_error`: the last failure's text on this thread, NUL terminated and cut to `cap`; returns its whole length.
///
/// # Safety
///
/// `buf` is null or `cap` writable bytes.
pub unsafe extern "C" fn gnoblin_last_error(buf: *mut u8, cap: usize) -> usize {
    let text = client::last_error();
    if !buf.is_null() && cap > 0 {
        let len = text.len().min(cap - 1);
        // SAFETY: `len + 1` of the caller's `cap` bytes are written.
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), buf, len);
            *buf.add(len) = 0;
        }
    }
    text.len()
}

/// `gnoblin_catalog_hash`: the hash of the compositor's `gnoblin.model` catalog, zero before the program is connected.
///
/// # Safety
///
/// None beyond the extern declaration it stands in for: it reads no pointer.
pub unsafe extern "C" fn gnoblin_catalog_hash() -> u64 {
    client::shared().map_or(0, |shared| shared.hashes[0])
}

/// What `gnoblin_std_object_api` and `gnoblin_services_object_api` are in a program: the object table of `namespace`, after the
/// compositor opened that library for the program's generation.
///
/// # Safety
///
/// `namespace` is readable for its length and `out` is writable.
pub unsafe extern "C" fn library_object_api(
    ctx: GnoblinCtx,
    namespace: GnoblinStr,
    out: *mut *const GnoblinObjectApi,
) -> i32 {
    guard(abi::E_PANIC, "object_api", || {
        // SAFETY: the caller lends the namespace's bytes.
        let name = unsafe { crate::bridge::raw::str_bytes(&namespace) };
        match open_namespace(ctx, &name) {
            // SAFETY: the caller passes a writable pointer.
            Ok(table) => unsafe { put(out, core::ptr::from_ref(table)) },
            Err(code) => code,
        }
    })
}

/// What `gnoblin_std_last_error` and `gnoblin_services_last_error` are in a program: the text of the last failure on this thread,
/// whichever library of the compositor's it came from.
///
/// # Safety
///
/// `buf` is null or `cap` writable bytes.
pub unsafe extern "C" fn library_last_error(buf: *mut u8, cap: usize) -> usize {
    // SAFETY: forwarded.
    unsafe { gnoblin_last_error(buf, cap) }
}
