//! The object tables of `gnoblin.std` and `gnoblin.services` for a program's generation.
//!
//! The core cannot name `GnoblinStdApi` or `GnoblinServicesApi`, so each library exports one function for the bridge
//! (`gnoblin_std_object_api`, `gnoblin_services_object_api`) that opens the library for a context and gives its object table, beside
//! the last-error text of its calls. The library is opened where a native plugin that links it is opened from
//! (`gnoblin_plugin_host::std_library`); opening a library that is already open gives the same mapping.
#![allow(unsafe_code)]

use core::ffi::{CStr, c_char, c_int, c_void};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::sync::LazyLock;

use gnoblin_core_abi::{GnoblinCtx, GnoblinObjectApi, GnoblinStr};
use gnoblin_plugin_host::std_library;

/// `dlopen`'s flags: bind now, and keep the library's symbols out of the global scope.
const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(file: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// `int32_t object_api(ctx, namespace, out)`.
type ObjectApiFn = unsafe extern "C" fn(GnoblinCtx, GnoblinStr, *mut *const GnoblinObjectApi) -> i32;
/// `size_t last_error(buf, cap)`.
type LastErrorFn = unsafe extern "C" fn(*mut u8, usize) -> usize;

/// The two functions of a library the bridge calls.
pub(crate) struct Library {
    object_api: ObjectApiFn,
    last_error: LastErrorFn,
}

impl Library {
    /// The object table of `namespace` for the generation `ctx`, opening the library for it.
    ///
    /// # Errors
    ///
    /// The library's code; its last-error text says why.
    pub(crate) fn object_api(&self, ctx: GnoblinCtx, namespace: &str) -> Result<&'static GnoblinObjectApi, i32> {
        let mut out: *const GnoblinObjectApi = core::ptr::null();
        // SAFETY: the library's own export, with a namespace borrowed for the call and a writable pointer.
        let rc = unsafe { (self.object_api)(ctx, GnoblinStr::borrowed(namespace), &raw mut out) };
        if rc < 0 {
            return Err(rc);
        }
        // SAFETY: on success the library wrote its table, which lives as long as the library, which is never closed.
        unsafe { out.as_ref() }.ok_or(gnoblin_core_abi::E_ERR)
    }

    /// The library's last-error text on this thread.
    pub(crate) fn last_error(&self) -> String {
        // SAFETY: a null buffer asks for the length only.
        let len = unsafe { (self.last_error)(core::ptr::null_mut(), 0) };
        let mut buf = vec![0u8; len + 1];
        // SAFETY: `buf` is `len + 1` writable bytes.
        unsafe { (self.last_error)(buf.as_mut_ptr(), buf.len()) };
        buf.truncate(len);
        String::from_utf8_lossy(&buf).into_owned()
    }
}

/// The library that serves namespace `index` of the wire's namespaces (1 is std, 2 is services).
///
/// # Errors
///
/// The library is not installed where a plugin's would be found, or lacks the bridge's exports.
pub(crate) fn library(index: u8) -> Result<&'static Library, String> {
    static STD: LazyLock<Result<Library, String>> = LazyLock::new(|| {
        open(
            &std_library::candidates(),
            c"gnoblin_std_object_api",
            c"gnoblin_std_last_error",
        )
    });
    static SERVICES: LazyLock<Result<Library, String>> = LazyLock::new(|| {
        open(
            &std_library::services_candidates(),
            c"gnoblin_services_object_api",
            c"gnoblin_services_last_error",
        )
    });
    let library = if index == 1 { &*STD } else { &*SERVICES };
    library.as_ref().map_err(Clone::clone)
}

fn open(candidates: &[PathBuf], object_api: &CStr, last_error: &CStr) -> Result<Library, String> {
    let mut tried = Vec::new();
    for path in candidates {
        let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
            continue;
        };
        // SAFETY: `name` is a NUL-terminated path for the call. The handle is never closed: the library serves for the process.
        let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            tried.push(path.display().to_string());
            continue;
        }
        // SAFETY: a live handle and NUL-terminated names.
        let (object, error) = unsafe { (dlsym(handle, object_api.as_ptr()), dlsym(handle, last_error.as_ptr())) };
        if object.is_null() || error.is_null() {
            return Err(format!(
                "{} has no {}: it predates program plugins",
                path.display(),
                object_api.to_string_lossy()
            ));
        }
        // SAFETY: the symbols are the library's exports of exactly these signatures (its ABI crate checks them).
        let library = unsafe {
            Library {
                object_api: core::mem::transmute::<*mut c_void, ObjectApiFn>(object),
                last_error: core::mem::transmute::<*mut c_void, LastErrorFn>(error),
            }
        };
        return Ok(library);
    }
    Err(format!(
        "the library is not installed (looked for {})",
        tried.join(", ")
    ))
}
