//! The three symbols the installed services library exports, declared for the linker.
//!
//! Nothing else of the library is a direct symbol: everything else is reached through the function table
//! `gnoblin_services_get_api` returns. The list is `gnoblin-services-abi/exports.txt`, and the build script's link stub defines exactly
//! those symbols, so a symbol declared here and missing from that list fails to link rather than failing at run time.
//!
//! A program plugin (feature `program`) links no services library: the object table comes from the bridge client, and the version is
//! this SDK's.
#![allow(unsafe_code)]

#[cfg(feature = "program")]
pub(crate) use gnoblin_bridge_client::exports::{
    library_last_error as gnoblin_services_last_error, library_object_api as program_object_api,
};
#[cfg(not(feature = "program"))]
use gnoblin_services_abi::{GnoblinServicesApi, ServicesGetApiFn};
use gnoblin_services_abi::{ServicesAbiVersionFn, ServicesLastErrorFn};

// SAFETY: these are the exports of `libgnoblin-services`, with the signatures declared by `gnoblin_services_abi` (the constants below
// make the compiler check that). The stub the build script links, and the real library at run time, both define them.
#[cfg(not(feature = "program"))]
unsafe extern "C" {
    pub(crate) fn gnoblin_services_abi_version(major: *mut u32, minor: *mut u32, patch: *mut u32);
    pub(crate) fn gnoblin_services_get_api(
        want_major: u32,
        built_minor: u32,
        out: *mut *const GnoblinServicesApi,
    ) -> i32;
    pub(crate) fn gnoblin_services_last_error(buf: *mut u8, cap: usize) -> usize;
}

/// `gnoblin_services_abi_version` in a program plugin: this SDK's services ABI, which the compositor's bridge serves.
///
/// # Safety
///
/// Each pointer is null or writable.
#[cfg(feature = "program")]
pub(crate) unsafe extern "C" fn gnoblin_services_abi_version(major: *mut u32, minor: *mut u32, patch: *mut u32) {
    // SAFETY: the caller passes null or writable pointers.
    unsafe {
        if let Some(major) = major.as_mut() {
            *major = gnoblin_services_abi::ABI_MAJOR;
        }
        if let Some(minor) = minor.as_mut() {
            *minor = gnoblin_services_abi::ABI_MINOR;
        }
        if let Some(patch) = patch.as_mut() {
            *patch = 0;
        }
    }
}

// The declarations above must have the signatures the ABI crate publishes.
const _: ServicesAbiVersionFn = gnoblin_services_abi_version;
#[cfg(not(feature = "program"))]
const _: ServicesGetApiFn = gnoblin_services_get_api;
const _: ServicesLastErrorFn = gnoblin_services_last_error;
