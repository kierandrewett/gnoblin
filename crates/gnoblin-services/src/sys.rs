//! The three symbols the installed services library exports, declared for the linker.
//!
//! Nothing else of the library is a direct symbol: everything else is reached through the function table `gnoblin_services_get_api`
//! returns. The list is `gnoblin-services-abi/exports.txt`, and the build script's link stub defines exactly those symbols, so a symbol
//! declared here and missing from that list fails to link rather than failing at run time.
#![allow(unsafe_code)]

use gnoblin_services_abi::{GnoblinServicesApi, ServicesAbiVersionFn, ServicesGetApiFn, ServicesLastErrorFn};

// SAFETY: these are the exports of `libgnoblin-services`, with the signatures declared by `gnoblin_services_abi` (the constants below
// make the compiler check that). The stub the build script links, and the real library at run time, both define them.
unsafe extern "C" {
    pub(crate) fn gnoblin_services_abi_version(major: *mut u32, minor: *mut u32, patch: *mut u32);
    pub(crate) fn gnoblin_services_get_api(
        want_major: u32,
        built_minor: u32,
        out: *mut *const GnoblinServicesApi,
    ) -> i32;
    pub(crate) fn gnoblin_services_last_error(buf: *mut u8, cap: usize) -> usize;
}

// The declarations above must have the signatures the ABI crate publishes.
const _: ServicesAbiVersionFn = gnoblin_services_abi_version;
const _: ServicesGetApiFn = gnoblin_services_get_api;
const _: ServicesLastErrorFn = gnoblin_services_last_error;
