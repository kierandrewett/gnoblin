//! `libgnoblin-services.so.1`, found and opened at run time, for the object table of `gnoblin.services`.
//!
//! A script runtime opens it as it opens std: the first time a script imports the services package, with `dlopen`, by its name and then
//! beside the core, so a shell that never imports it runs where it is not installed. The library has one function past its table's
//! header, `object_api`; everything else a script does with it goes through the classes of its catalog.

use core::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use gnoblin_core_abi::{E_ABI, GnoblinCtx, GnoblinObjectApi, GnoblinStr};
use gnoblin_services_abi::{ABI_MAJOR, ABI_MINOR, GnoblinServicesApi, SONAME};

use crate::StdError;
use crate::library::{LastErrorFn, open_library, symbol, text_of};

type GetApiFn = unsafe extern "C" fn(want_major: u32, built_minor: u32, out: *mut *const GnoblinServicesApi) -> i32;

/// The last-error function of the services library, as an address (zero before it is opened): the object protocol's client takes a plain
/// function to read the text of a failure, and the library is one per process.
static LAST_ERROR: AtomicUsize = AtomicUsize::new(0);

/// The text the services library left for the last failure on this thread, or the empty string when it is not open: the function to
/// hand `gnoblin_object::client::Api::new` for the table [`ServicesLib::object_api`] returns.
pub fn services_last_error_text() -> String {
    let address = LAST_ERROR.load(Ordering::Acquire);
    if address == 0 {
        return String::new();
    }
    // SAFETY: the address was stored from a `LastErrorFn` of a library that is never unmapped (`-z nodelete`).
    let last_error = unsafe { core::mem::transmute::<usize, LastErrorFn>(address) };
    text_of(last_error).unwrap_or_default()
}

/// The installed services library: its table.
pub struct ServicesLib {
    api: &'static GnoblinServicesApi,
}

impl ServicesLib {
    /// Opens the library. `anchor` is the address of any function of the core library the shell runs in.
    ///
    /// # Errors
    ///
    /// The text a shell reports: the library is not installed (it names the file and where it looked), is of another ABI major, or is
    /// older than this layer needs.
    pub fn load(anchor: *const c_void) -> Result<ServicesLib, String> {
        let handle = open_library(SONAME, "gnoblin-services", anchor)?;
        let get_api = symbol(handle, SONAME, "gnoblin_services_get_api")?;
        let last_error = symbol(handle, SONAME, "gnoblin_services_last_error")?;
        // SAFETY: the two exports have the types the services ABI crate declares (`ServicesGetApiFn`, `ServicesLastErrorFn`).
        let (get_api, last_error): (GetApiFn, LastErrorFn) = unsafe {
            (
                core::mem::transmute::<*mut c_void, GetApiFn>(get_api),
                core::mem::transmute::<*mut c_void, LastErrorFn>(last_error),
            )
        };
        let mut table: *const GnoblinServicesApi = core::ptr::null();
        // SAFETY: `get_api` writes one pointer through the pointer it is given, a live local.
        let code = unsafe { get_api(ABI_MAJOR, ABI_MINOR, &raw mut table) };
        // SAFETY: on success the library wrote a pointer to its static table, which is never unmapped (`-z nodelete`).
        let api = unsafe { table.as_ref() };
        match api {
            Some(api) if code >= 0 && api.size as usize >= size_of::<GnoblinServicesApi>() => {
                LAST_ERROR.store(last_error as usize, Ordering::Release);
                Ok(ServicesLib { api })
            }
            Some(api) if code >= 0 => Err(format!(
                "the installed {SONAME} is older than this runtime: its table is {} bytes and the runtime needs {}",
                api.size,
                size_of::<GnoblinServicesApi>()
            )),
            _ => Err(format!(
                "cannot use {SONAME}: {}",
                text_of(last_error).unwrap_or_else(|| format!("get_api failed with code {code}"))
            )),
        }
    }

    /// The object protocol's table of `namespace` (`gnoblin.services`) for the generation `ctx`. The table is static; wrap it with
    /// `gnoblin_object::client::Api::new(table, ctx, services_last_error_text)`.
    ///
    /// # Errors
    ///
    /// The library does not serve the namespace.
    pub fn object_api(&self, ctx: GnoblinCtx, namespace: &str) -> Result<&'static GnoblinObjectApi, StdError> {
        let mut table: *const GnoblinObjectApi = core::ptr::null();
        // SAFETY: `namespace` is borrowed for the call and `table` is a live local the library writes.
        let code = unsafe { (self.api.object_api)(ctx, GnoblinStr::borrowed(namespace), &raw mut table) };
        if code < 0 {
            let text = services_last_error_text();
            return Err(StdError::new(
                code,
                if text.is_empty() {
                    format!("object_api failed with code {code}")
                } else {
                    text
                },
            ));
        }
        // SAFETY: on success the library wrote a pointer to its static table, which is never unmapped.
        unsafe { table.as_ref() }
            .ok_or_else(|| StdError::new(E_ABI, format!("{SONAME} gave no object table for `{namespace}`")))
    }
}

/// Whether `namespace` is the one the services library serves: what a runtime routes to it.
#[must_use]
pub fn serves(namespace: &str) -> bool {
    namespace == gnoblin_services_abi::NAMESPACE
}
