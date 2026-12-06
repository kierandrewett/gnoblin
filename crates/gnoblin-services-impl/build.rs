//! Link flags of the services library.
//!
//! The library's identity is set here, as std's is: the SONAME `libgnoblin-services.so.1` (Cargo derives the file name
//! `libgnoblin_services_impl.so`; dist installs the file under the SONAME), `-z nodelete` (a retired plugin generation's registrations
//! and the library's own thread may still point into it, so it is never unmapped), and `-z defs` (an unresolved symbol fails the link,
//! not the first call).
//!
//! The library needs the core, and says so through the core SDK crate, whose build script links the core's stub, so
//! `NEEDED libgnoblin-core.so.1` is recorded and nothing of the core's internals is linked.
//!
//! The build tree is staged too: `target/<profile>/libgnoblin-services.so.1` is made a link to the library Cargo writes as
//! `deps/libgnoblin_services_impl.so` (there whenever the crate is built, unlike the uplifted copy, which a dependency build does
//! not write), so a test or a plugin run from the build tree finds the SONAME beside the other binaries. `cargo xtask stage` links
//! the same copy, so a rerun of either leaves the tree as it was (a test in `xtask` keeps the two on one target).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let soname = gnoblin_services_abi::SONAME;
    println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,{soname}");
    println!("cargo:rustc-cdylib-link-arg=-Wl,-z,nodelete");
    println!("cargo:rustc-cdylib-link-arg=-Wl,-z,defs");
    // The core is the library beside this one in a build tree and in an install, so the library loaded on its own (`ldd`, `dist-check`)
    // finds it.
    println!("cargo:rustc-cdylib-link-arg=-Wl,-rpath,$ORIGIN");
    println!("cargo:rerun-if-changed=build.rs");
    // The catalog of `gnoblin.services` the object protocol serves, written into `OUT_DIR` (nothing of it is committed).
    gnoblin_sdkgen::emit_for_build(&["objects"]);
    stage_soname_link(soname);
}

/// Links `<soname>` to `deps/libgnoblin_services_impl.so` in the profile directory this build writes to. The link may dangle until Cargo has
/// linked the library. A layout other than `<target>/<profile>/build/<package>/out` is left alone, and a failure is a warning, never a
/// failed build.
fn stage_soname_link(soname: &str) {
    let Some(out_dir) = env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let (Some(profile_dir), Some(build_dir)) = (out_dir.ancestors().nth(3), out_dir.ancestors().nth(2)) else {
        return;
    };
    if build_dir.file_name() != Some("build".as_ref()) {
        return;
    }
    let link = profile_dir.join(soname);
    let temporary = profile_dir.join(format!("{soname}.stage"));
    let _ = fs::remove_file(&temporary);
    let linked = std::os::unix::fs::symlink("deps/libgnoblin_services_impl.so", &temporary)
        .and_then(|()| fs::rename(&temporary, &link));
    if let Err(error) = linked {
        println!(
            "cargo:warning=cannot stage {}: {error}; run `cargo xtask stage`",
            Path::new(&link).display()
        );
    }
}
