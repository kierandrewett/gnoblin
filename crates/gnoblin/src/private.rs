//! What `#[gnoblin::main]` expands to call. Not public API: the names here change without notice.
//!
//! A native plugin exports one symbol, `gnoplugin_entry_v1`, which returns a static [`GnoblinPluginEntry`]. The macro emits
//! that symbol and the static; the descriptor's function pointers are the ones in this module, so the macro itself holds
//! no logic and no `unsafe`. `init` is where a plugin generation starts: it checks the installed core's ABI major, installs
//! the panic hook that reports to the core, and calls the author's function.
#![allow(unsafe_code)]

use std::fmt::Display;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

use crate::abi::{self as abi, GnoblinApi, GnoblinCtx, GnoblinPluginStats};
pub use crate::abi::{GnoblinPluginEntry, GnoblinStr};

use crate::gnoblin::{CALLS, DROPS, Host, LogLevel, REGISTERED};
use crate::sys;

/// The plugin's entry function, recorded by `gnoplugin_entry_v1` before the core calls `init`.
type UserFn = fn(&'static Host) -> Result<(), String>;

static USER: OnceLock<UserFn> = OnceLock::new();

thread_local! {
    /// The handle of the generation whose entry function ran last on this thread.
    static CURRENT: std::cell::Cell<Option<&'static Host>> = const { std::cell::Cell::new(None) };
}

/// The handle of the generation that last started on this thread, for libraries a plugin uses that have no `&Host` to hand
/// (`gnoblin-std`'s `Workspace::new("main")`). These statics belong to the plugin's own library, and a plugin's generations run on
/// the host thread one after the other, so this is the plugin's generation that is running; `None` outside a plugin's entry.
pub fn current_gnoblin() -> Option<&'static Host> {
    CURRENT.with(std::cell::Cell::get)
}

/// Records the author's function. Called by the generated `gnoplugin_entry_v1`; a second call keeps the first.
pub fn set_user(user: UserFn) {
    let _ = USER.set(user);
}

/// The raw context handle of `g`'s generation: the first argument of every function in `libgnoblin-std`'s table, which
/// the std SDK passes on behalf of the plugin.
pub fn ctx_of(g: &Host) -> GnoblinCtx {
    g.ctx()
}

/// The installed core's function table, as `g` holds it: for `libgnoblin-std`, which registers providers and sets settings
/// through functions the SDK has no wrapper for.
pub fn api_of(g: &Host) -> &'static GnoblinApi {
    g.api()
}

/// The last error text on this thread, as the core wrote it (`E_NAME: what`).
pub fn last_error() -> String {
    crate::error::last_error_text()
}

/// A handle on the generation `ctx`, made by `libgnoblin-std` (which runs inside the plugin's process and is given only the
/// handle) to talk to the installed core as that generation: the same table, the same context, the same calls a plugin makes.
///
/// # Errors
///
/// The installed core refuses the ABI major this crate was built for.
pub fn gnoblin_for(ctx: GnoblinCtx) -> crate::host::Result<Host> {
    let mut table: *const GnoblinApi = core::ptr::null();
    // SAFETY: `gnoblin_get_api` writes one pointer through the pointer it is given, a live local.
    let rc = unsafe { sys::gnoblin_get_api(abi::ABI_MAJOR, abi::ABI_MINOR, &mut table) };
    crate::error::check(rc)?;
    // SAFETY: on success the core wrote a pointer to its static table, which is never unmapped (the core is linked with
    // `-z nodelete`), so the reference is valid for the rest of the process.
    let api = unsafe { table.as_ref() }.ok_or_else(|| crate::host::CoreError::from_code(abi::E_ABI))?;
    Ok(Host::new(api, ctx))
}

/// Whether the installed core whose table `g` holds has the guest operations (`operation_begin`, `operation_finish`): the table ends after
/// the second.
fn has_guest_operations(g: &Host) -> bool {
    abi::table_has(
        g.api().size,
        core::mem::offset_of!(GnoblinApi, operation_finish) + size_of::<usize>(),
    )
}

/// Begins an `operation` of the core (`gnoblin.model`) for a library that is the core's guest in the plugin's process (libgnoblin-services),
/// which a method of its classes hands to the plugin. The handle carries one reference the caller owns: it hands it to the plugin as an
/// object of `gnoblin.model`, or lets it go with that namespace's `release`. The core holds the operation until it settles. The caller
/// settles it once with [`operation_finish`]; one it has not settled when the generation ends fails with `cancelled` then. Plugin thread.
///
/// # Errors
///
/// The installed core predates the function (`Unsupported`), or the generation is not live.
pub fn operation_begin(g: &Host) -> crate::host::Result<abi::GnoblinObj> {
    if !has_guest_operations(g) {
        return Err(crate::host::CoreError::new(
            crate::host::ErrorKind::Unsupported,
            "the installed core predates operations of a guest library",
        ));
    }
    let mut op: abi::GnoblinObj = 0;
    // SAFETY: `operation_begin` is a function of the table the size check found, and `op` is a live local it writes.
    crate::error::check(unsafe { (g.api().operation_begin)(g.ctx(), &raw mut op) })?;
    Ok(op)
}

/// Settles the operation `op` that [`operation_begin`] began: succeeded with no value for `Ok`, failed with the code (`unavailable`,
/// `not_found`, ...) and the words for `Err`. Its listeners are told from the next turn. Plugin thread.
///
/// # Errors
///
/// The operation settled already (`Refused`: it settles once, and a plugin may have cancelled it), `op` is not an operation this function
/// may settle (`Type`) or is gone (`Stale`), the generation is not live, or the installed core predates the function (`Unsupported`).
pub fn operation_finish(g: &Host, op: abi::GnoblinObj, outcome: Result<(), (&str, &str)>) -> crate::host::Result<()> {
    if !has_guest_operations(g) {
        return Err(crate::host::CoreError::new(
            crate::host::ErrorKind::Unsupported,
            "the installed core predates operations of a guest library",
        ));
    }
    let (code, words) = outcome.err().unwrap_or(("", ""));
    // SAFETY: `operation_finish` is a function of the table the size check found; both strings are borrowed for the call.
    crate::error::check(unsafe {
        (g.api().operation_finish)(g.ctx(), op, GnoblinStr::borrowed(code), GnoblinStr::borrowed(words))
    })
}

/// Sets the compositor setting `key` (as `gnoblin_config::observer` names it, such as `motion.map_fade_ms`) to the whole number
/// `value`, through `setting_set`: for a bundled plugin that owns a compositor setting (`window-fades`). Any thread.
///
/// # Errors
///
/// The core has no such key (`NoSuchMember`), the key holds another kind (`Type`), or refuses the value (`Refused`).
pub fn setting_set_uint(g: &Host, key: &str, value: u64) -> crate::host::Result<()> {
    let raw = abi::GnoblinValue {
        size: u32::try_from(core::mem::size_of::<abi::GnoblinValue>()).unwrap_or(u32::MAX),
        kind: abi::VALUE_UINT,
        flags: 0,
        reserved: 0,
        bits: value,
        ptr: core::ptr::null(),
        len: 0,
    };
    // SAFETY: `key` and `raw` are live for the call, and `setting_set` is a function of the core's table.
    crate::error::check(unsafe { (g.api().setting_set)(g.ctx(), key.as_ptr(), key.len(), &raw const raw) })
}

/// The root of the object model for the entry function: [`root_of`](crate::objects::root_of) of the generation, the one root every
/// callback of the generation is handed, made once and leaked like the host handle.
pub fn root(host: &'static Host) -> Result<&'static crate::Gnoblin, String> {
    // The classes read the compositor's tree, so the generation attaches to it before the author's function runs: the windows that are
    // open already are in `clients` from the first line.
    match host.attach() {
        // One turn of the dispatch, so what the compositor already has (its windows) is in the collections before the author reads them.
        Ok(()) => {
            host.dispatch(0).map_err(|error| error.to_string())?;
        }
        // A core with no link to a compositor (the bare core a test host loads a plugin on) has no tree to attach to, and the plugin
        // still starts: what it reads from the tree fails at the read, as it would have. Every other failure to attach is the plugin's
        // start error: a compositor that refuses or does not answer is not a bare core.
        Err(error) if no_compositor_link(&error) => {}
        Err(error) => return Err(error.to_string()),
    }
    crate::objects::root_of(host.ctx()).map_err(|error| error.to_string())
}

/// What the core says to `tree_attach` when the host gave it no link to a compositor (`Session::attach_as`, in `gnoblin-core-impl`).
/// The ABI has no code of its own for it, so the text is what tells it from a link that failed.
const NO_LINK_TEXT: &str = "this core has no link to a compositor";

/// Whether `error` is the core saying it has no link to a compositor, and not a link that was refused, timed out or broke.
fn no_compositor_link(error: &crate::host::CoreError) -> bool {
    error.kind() == crate::host::ErrorKind::Failed && error.message().contains(NO_LINK_TEXT)
}

/// What an entry function may return: nothing, or a `Result` whose error is shown to the user.
#[diagnostic::on_unimplemented(
    message = "the entry function returns `{Self}`; it must return `()` or `Result<(), E>` where `E` implements `Display`",
    label = "the function `#[gnoblin::main]` marks returns this",
    note = "`gnoblin::Result<()>` is the usual choice: `fn plugin(g: &Gnoblin) -> gnoblin::Result<()>`"
)]
pub trait IntoInit {
    /// The outcome as the text of a failure, if any.
    fn into_init(self) -> Result<(), String>;
}

impl IntoInit for () {
    fn into_init(self) -> Result<(), String> {
        Ok(())
    }
}

impl<T, E: Display> IntoInit for Result<T, E> {
    fn into_init(self) -> Result<(), String> {
        self.map(drop).map_err(|error| error.to_string())
    }
}

/// The descriptor a plugin exports, built at compile time.
pub const fn entry(label: GnoblinStr) -> GnoblinPluginEntry {
    GnoblinPluginEntry {
        size: size_of::<GnoblinPluginEntry>() as u32,
        abi_major: abi::ABI_MAJOR,
        abi_minor_built: abi::ABI_MINOR,
        flags: 0,
        init,
        shutdown,
        stats: Some(plugin_stats),
        label,
    }
}

/// Starts one generation: checks the ABI, installs the panic hook, calls the plugin's function.
///
/// # Safety
///
/// Called by the core's loader with a context it made for this generation, on the host thread.
/// `api` is ignored in favour of the table `gnoblin_get_api` returns, so the version check is the NEEDED core's.
pub unsafe extern "C" fn init(_api: *const GnoblinApi, ctx: GnoblinCtx) -> i32 {
    let mut table: *const GnoblinApi = core::ptr::null();
    // SAFETY: `gnoblin_get_api` writes one pointer through the pointer it is given, a live local.
    let rc = unsafe { sys::gnoblin_get_api(abi::ABI_MAJOR, abi::ABI_MINOR, &mut table) };
    if rc != abi::E_OK {
        return rc;
    }
    // SAFETY: on success the core wrote a pointer to its static table, which is never unmapped (the core is linked with
    // `-z nodelete`), so the reference is valid for the rest of the process.
    let Some(api) = (unsafe { table.as_ref() }) else {
        return abi::E_ABI;
    };
    install_panic_hook(api, ctx);
    // The handle is leaked: sixteen bytes per generation, so the author's closures may capture `g` for as long as the plugin runs
    // (`g.bind("Super+Return", || g.spawn("foot"))`). The core never unmaps a generation's code, so what the box costs is
    // what the library already costs, and a handle kept past its generation fails with `Retired` instead of acting.
    let g: &'static Host = Box::leak(Box::new(Host::new(api, ctx)));
    CURRENT.with(|current| current.set(Some(g)));
    let Some(user) = USER.get() else {
        g.log_at(LogLevel::CoreError, "the plugin's entry function was not recorded");
        return abi::E_LOAD;
    };
    match catch_unwind(AssertUnwindSafe(|| user(g))) {
        Ok(Ok(())) => abi::E_OK,
        Ok(Err(message)) => {
            // SAFETY: `set_last_error` reads `len` bytes at `msg` for the call.
            let _ = unsafe { (api.set_last_error)(ctx, message.as_ptr(), message.len()) };
            g.log_at(LogLevel::CoreError, &format!("plugin init error: {message}"));
            abi::E_LOAD
        }
        // The panic hook has already reported the message to the core.
        Err(_) => abi::E_PANIC,
    }
}

/// The plugin's retirement hook. The core runs registered shutdown hooks itself, so there is nothing left for the
/// entry's own `shutdown` to do.
pub extern "C" fn shutdown(_ctx: GnoblinCtx) {}

/// Fills the counters the lifetime tests read.
///
/// # Safety
///
/// `out` must be null or point at a writable `GnoblinPluginStats`.
pub unsafe extern "C" fn plugin_stats(out: *mut GnoblinPluginStats) {
    // SAFETY: the caller guarantees `out` is null or writable.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = GnoblinPluginStats {
            registered: REGISTERED.load(Ordering::Relaxed),
            calls: CALLS.load(Ordering::Relaxed),
            drops: DROPS.load(Ordering::Relaxed),
        };
    }
}

/// Routes panics in this plugin's libstd to the core's log with the generation. The plugin is a separate copy of libstd,
/// so without this a panic would print only the default message on stderr and the core would not know which generation
/// it came from.
fn install_panic_hook(api: &'static GnoblinApi, ctx: GnoblinCtx) {
    std::panic::set_hook(Box::new(move |info| {
        let text = describe(info);
        // SAFETY: `report_panic` reads `len` bytes at `msg` for the call and may be called from any thread.
        let _ = unsafe { (api.report_panic)(ctx, text.as_ptr(), text.len()) };
    }));
}

fn describe(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with a non-text payload".to_owned());
    match info.location() {
        Some(location) => format!(
            "{message} at {}:{}:{}",
            location.file(),
            location.line(),
            location.column()
        ),
        None => message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{CoreError, ErrorKind};

    #[test]
    fn a_core_with_no_link_to_a_compositor_is_the_one_attach_failure_the_entry_goes_on_after() {
        let text = "tree_attach: this core has no link to a compositor (the host gave it none)";
        assert!(no_compositor_link(&CoreError::new(ErrorKind::Failed, text)));
    }

    #[test]
    fn every_other_attach_failure_is_the_plugins_start_error() {
        for (kind, text) in [
            (ErrorKind::Failed, "tree_attach: the compositor is not listening"),
            (
                ErrorKind::Refused,
                "tree_attach: refused: this core has no link to a compositor",
            ),
            (ErrorKind::Busy, "tree_attach: plugin-already-attached"),
            (ErrorKind::Timeout, "tree_attach: no attach answer"),
            (ErrorKind::Failed, ""),
        ] {
            assert!(!no_compositor_link(&CoreError::new(kind, text)), "{kind:?}: {text}");
        }
    }
}
