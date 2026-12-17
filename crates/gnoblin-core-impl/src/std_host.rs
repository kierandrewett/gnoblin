//! Std on the plugin host's own context: the one object model every plugin shares.
//!
//! The plugin host ([`crate::native_plugin`]) opens `libgnoblin-std.so.1` itself before it loads any plugin, when the library is
//! installed, and asks it to register its defaults (the window manager, the portal dialog UI and the configuration observer) on a
//! context of the host's own: not a plugin generation, so the registrations and the object model on it (windows, outputs,
//! workspaces) outlive every plugin. Every plugin that uses std works on that one model, and a plugin that reloads, fails or is turned
//! off takes only what it made. The context is closed only when the compositor lets go of the plugin host, whose tree the model
//! describes; the host then opens std again on a new one, before its plugins start again.
//!
//! The library is found through `$GNOBLIN_STD_DIR`, then beside the core (`<libdir>/libgnoblin-std.so.1`, which is where an
//! install and a build tree put it), then by its name through the dynamic loader's own search
//! (`gnoblin_plugin_host::std_library::candidates`, the rule a native plugin that links std is loaded by too). A session that
//! cannot find it says so once and runs core-only: `NullWm` and `no-ui` are the safe defaults, not failures, and plugins that use
//! std do not start.
//!
//! This module names no std crate. It opens a library by name and calls the one function the library exports for this
//! (`gnoblin_std_init`), so the core is the same bytes whether std is installed or not.
#![allow(unsafe_code)]

use core::ffi::{CStr, c_char, c_int, c_void};
use std::ffi::CString;
use std::path::PathBuf;

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_plugin_host::std_library;

use crate::log;
use crate::registry;

/// The symbol the library exports to register its defaults: `int gnoblin_std_init(uint64_t ctx)`.
const INIT_SYMBOL: &CStr = c"gnoblin_std_init";

/// `dlopen`'s flags: bind now, and keep the library's symbols out of the global scope.
const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(file: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

/// What the host did.
#[derive(Debug, PartialEq, Eq)]
pub enum StdHostOutcome {
    /// Std registered its defaults on `ctx`, from the file `path`.
    Installed {
        /// The library's file.
        path: PathBuf,
        /// The host's context std registered on.
        ctx: GnoblinCtx,
    },
    /// Std is not installed, or would not load, or would not register: the session runs core-only.
    CoreOnly(String),
}

fn error_text() -> String {
    // SAFETY: `dlerror` returns null or a NUL-terminated message owned by the loader, read at once.
    let message = unsafe { dlerror() };
    if message.is_null() {
        "unknown error".to_owned()
    } else {
        // SAFETY: as above.
        unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned()
    }
}

/// Opens std and registers its defaults on a context of the host's own. Call it on the plugin host's thread, before any plugin
/// loads: the context belongs to the calling thread, and the plugins of the host share that thread and the model on the context.
pub fn install() -> StdHostOutcome {
    let tried = std_library::candidates();
    let mut why = Vec::new();
    for path in &tried {
        // A path that is a bare name is searched for; a path that names a file is opened only when it exists, so a missing
        // file reads as "not there" and not as a loader error.
        if path.components().count() > 1 && !path.is_file() {
            why.push(format!("{}: no such file", path.display()));
            continue;
        }
        let Ok(name) = CString::new(path.as_os_str().as_encoded_bytes()) else {
            continue;
        };
        // SAFETY: `name` is a valid NUL-terminated path for the call. `dlopen` runs the library's constructors, which std
        // has none of (a provider library has no ELF constructor).
        let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            why.push(format!("{}: {}", path.display(), error_text()));
            continue;
        }
        // SAFETY: `handle` is a live handle from `dlopen`, and the symbol name is NUL-terminated.
        let init = unsafe { dlsym(handle, INIT_SYMBOL.as_ptr()) };
        if init.is_null() {
            return StdHostOutcome::CoreOnly(format!("{} does not export gnoblin_std_init", path.display()));
        }
        // SAFETY: the symbol has the signature this module documents; std is built against the same ABI major, which
        // `gnoblin_std_init` itself checks through the core's table.
        let init: unsafe extern "C" fn(GnoblinCtx) -> i32 = unsafe { core::mem::transmute(init) };
        let ctx = new_context(path);
        // SAFETY: `ctx` is a live context made for this call on this thread.
        let rc = unsafe { init(ctx) };
        if rc != gnoblin_core_abi::E_OK {
            return StdHostOutcome::CoreOnly(format!(
                "{} refused to register its providers ({rc}): {}",
                path.display(),
                crate::guard::last_error()
            ));
        }
        return StdHostOutcome::Installed {
            path: path.clone(),
            ctx,
        };
    }
    StdHostOutcome::CoreOnly(format!("not found ({})", why.join("; ")))
}

/// A context for the std library: a generation of the host's own that is active from the start and retires only when the host
/// closes it, so what std registers on it outlives every plugin.
fn new_context(path: &std::path::Path) -> GnoblinCtx {
    let ctx = registry::new_context(&path.display().to_string(), 0);
    // An active generation is one whose registrations receive events: the shared model's listeners stand on this context.
    if let Err(why) = registry::activate(ctx) {
        log::warn!(area = "std", "the std context did not activate: {why}");
    }
    ctx
}
