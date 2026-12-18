//! The services ABI's table and exports.
//!
//! `libgnoblin-services` serves the desktop services a plugin reads (the battery, and in later versions audio, media players,
//! notifications and the rest) as the classes of the namespace `gnoblin.services`, through the object protocol. Its table therefore
//! has one function beyond the header: `object_api`, which hands out the protocol's table. Everything a plugin does with the library
//! goes through the classes, so a service added to the catalog adds no function here.
//!
//! The rules are the core's and std's: no Rust type crosses the boundary, strings are `(pointer, length)` UTF-8, inputs are borrowed for
//! the call, each side frees what it allocated, the table starts with `size: u32` and only grows within a major. The library takes the
//! **core's** generation context (`GnoblinCtx`), acts on the compositor only through the installed core, and never runs a plugin
//! callback inside a call: what changed is told from the next turn of the plugin's dispatch.

// The declaration macros (`abi_aliases!` and the others) are in scope from the core's declarations: see its `macros.rs`.
use crate::abi::{GnoblinCtx, GnoblinObjectApi, GnoblinStr};

abi_aliases! {}

abi_callbacks! {}

abi_consts! {}

abi_structs! {
    /// The function table of `libgnoblin-services`, returned by `gnoblin_services_get_api`. A caller reads `size` before it calls a
    /// function past the header: a table of an older minor is shorter.
    pub struct GnoblinServicesApi {
        /// The size of this struct as the library built it.
        pub size: u32,
        /// The services ABI major of the library.
        pub major: u32,
        /// The services ABI minor of the library.
        pub minor: u32,
        /// Zero.
        pub reserved: u32,

        /// The object protocol (`gnoblin_core_abi::GnoblinObjectApi`) of `namespace`: the classes this library serves, `gnoblin.services`.
        /// The table is static, the same for every context, and valid for the life of the process. `E_NO_SUCH_MEMBER` for a namespace
        /// this library does not serve. A generation is attached the first time it makes an object; nothing is registered with the
        /// core, so a plugin that uses a service changes no policy of the desktop.
        pub object_api: unsafe extern "C" fn(ctx: GnoblinCtx, namespace: GnoblinStr, out: *mut *const GnoblinObjectApi) -> i32,
    }
}

abi_exports! {
    /// `void gnoblin_services_abi_version(major, minor, patch)`: the services ABI version of the installed library. Never fails.
    ServicesAbiVersionFn => gnoblin_services_abi_version = unsafe extern "C" fn(major: *mut u32, minor: *mut u32, patch: *mut u32);
    /// `int32_t gnoblin_services_get_api(want_major, built_minor, out)`: the function table. A different major returns `E_ABI` with
    /// the two versions in `gnoblin_services_last_error`; a newer `built_minor` than the library's still succeeds and the table's
    /// `size` says which functions exist.
    ServicesGetApiFn => gnoblin_services_get_api = unsafe extern "C" fn(want_major: u32, built_minor: u32, out: *mut *const GnoblinServicesApi) -> i32;
    /// `size_t gnoblin_services_last_error(buf, cap)`: copies the text of the last failure of a services call on this thread, NUL
    /// terminated and truncated to `cap`, and returns its full length.
    ServicesLastErrorFn => gnoblin_services_last_error = unsafe extern "C" fn(buf: *mut u8, cap: usize) -> usize;
    /// `int32_t gnoblin_services_object_api(ctx, namespace, out)`: writes the object protocol of `namespace` to `out`, as the table's
    /// `object_api` does. For a host that cannot name the table's type: the compositor's bridge, which serves the services' classes to
    /// a program plugin.
    ServicesObjectApiFn => gnoblin_services_object_api = unsafe extern "C" fn(ctx: GnoblinCtx, namespace: GnoblinStr, out: *mut *const GnoblinObjectApi) -> i32;
}
