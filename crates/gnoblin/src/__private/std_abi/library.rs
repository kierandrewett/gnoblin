//! What names `libgnoblin-std`: its version, SONAME, link name and exports.
//!
//! This file has no other dependency, so a build script includes it too (`gnoblin`'s `build.rs`, to link the std library's stub).

/// The std ABI major version: the number in the SONAME `libgnoblin-std.so.1`. With the test feature `next-major` it is 2 while the
/// SONAME stays `.1` (see the core's `ABI_MAJOR`).
pub const ABI_MAJOR: u32 = if cfg!(feature = "next-major") { 2 } else { 1 };

/// The std ABI minor version: the count of additive revisions within the major. With the test feature `next-minor` it is 1 and the
/// table carries one more function (`uptime_ms`).
pub const ABI_MINOR: u32 = if cfg!(feature = "next-minor") { 1 } else { 0 };

/// The library patch level: the `<patch>` of `libgnoblin-std.so.<major>.<minor>.<patch>`. A `next-minor` build is a patch ahead too.
pub const ABI_PATCH: u32 = if cfg!(feature = "next-minor") { 1 } else { 0 };

/// True when the crate was built with the test-only `next-minor` feature. `cargo xtask abi-check` refuses such a build.
pub const NEXT_MINOR_FEATURE: bool = cfg!(feature = "next-minor");

/// True when the crate was built with the test-only `next-major` feature. `cargo xtask abi-check` refuses such a build too.
pub const NEXT_MAJOR_FEATURE: bool = cfg!(feature = "next-major");

/// The SONAME of the std library, and so the name a std plugin records as NEEDED.
pub const SONAME: &str = "libgnoblin-std.so.1";

/// The name the linker is told to link (`-lgnoblin-std`).
pub const LINK_NAME: &str = "gnoblin-std";

/// The environment variable that points the link at an installed std library instead of a stub.
pub const LIB_DIR_VAR: &str = "GNOBLIN_STD_LIB_DIR";

/// The direct exports of the std library, one per line. The stub library, `dist-check` and the header read this.
pub const EXPORTS_TEXT: &str = include_str!("exports.txt");

/// The symbols in [`EXPORTS_TEXT`].
pub fn export_names() -> impl Iterator<Item = &'static str> {
    EXPORTS_TEXT.lines().map(str::trim).filter(|line| !line.is_empty())
}
