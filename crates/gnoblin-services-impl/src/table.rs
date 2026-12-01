//! The function table `gnoblin_services_get_api` hands out: the header and the one function past it.

use gnoblin_core_abi as abi;
use gnoblin_services_abi::{ABI_MAJOR, ABI_MINOR, GnoblinServicesApi};

/// The table. Its `size` is this build's, so a caller built against a later minor reads only what exists.
pub(crate) static API: GnoblinServicesApi = GnoblinServicesApi {
    size: size_of::<GnoblinServicesApi>() as u32,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    reserved: 0,
    object_api: crate::object::object_api,
};

const _: () = assert!(core::mem::offset_of!(GnoblinServicesApi, object_api) == abi::API_HEADER_BYTES);
