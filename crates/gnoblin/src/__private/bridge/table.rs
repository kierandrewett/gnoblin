//! The program's `GnoblinApi`: each function marshals its arguments into a call on the bridge, or answers in the program when it needs
//! nothing of the host (`post`, `dispatch`, `wake_fd`, freeing what this table handed out).
//!
//! The argument layout of each operation is the order the function's parameters are written in below; the host's `bridge::serve`
//! reads them in the same order. Text the table lends (`class_name`, `node_children`, a list read by `node_get`) stays valid until the
//! next call into the table on the thread, as in process; what the catalog describes stays valid for the life of the process.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::HashMap;

use crate::abi::{
    self as abi, GnoblinAnswerFn, GnoblinApi, GnoblinBuf, GnoblinClaim, GnoblinClaimFn, GnoblinCtx, GnoblinCtxInfo,
    GnoblinDropFn, GnoblinEventFn, GnoblinExitFn, GnoblinFrameHookFn, GnoblinHitTestFn, GnoblinInputHookFn,
    GnoblinInvokeFn, GnoblinMember, GnoblinMemberFn, GnoblinNode, GnoblinNodeFn, GnoblinNodes, GnoblinObjectApi,
    GnoblinPending, GnoblinPostFn, GnoblinProc, GnoblinProtocolArg, GnoblinProtocolFn, GnoblinReg, GnoblinShutdownFn,
    GnoblinSpawn, GnoblinStats, GnoblinStr, GnoblinTimerFn, GnoblinTiming, GnoblinValue, GnoblinWriteStageFn,
    GnoblinWriteStagePeekFn,
};

use crate::bridge::client::{self, Callback, Local, ProgramClosures, Reply, refuse};
use crate::bridge::raw::{self, Arena};
use crate::bridge::wire::{Member, Reader, Value, Writer, op};

/// The table, with `size` cut to what the host's table has: a function the host lacks is one the program's SDK sees as missing.
pub(crate) fn table(host_size: u32) -> GnoblinApi {
    GnoblinApi {
        size: (size_of::<GnoblinApi>() as u32).min(host_size),
        major: abi::ABI_MAJOR,
        minor: abi::ABI_MINOR,
        reserved: 0,
        ctx_info,
        log,
        report_panic,
        set_last_error,
        on_shutdown,
        request_reload,
        request_exit,
        buf_free,
        value_free,
        catalog_class,
        catalog_member,
        catalog_each,
        on_signal,
        remove,
        post,
        dispatch,
        stats,
        tree_attach,
        tree_root,
        node_exists,
        node_class,
        node_parent,
        node_children,
        node_get,
        class_name,
        write_create,
        write_destroy,
        write_insert,
        write_set,
        write_call,
        flush,
        cancel,
        on_change,
        on_node_created,
        on_node_destroyed,
        claim,
        timer_add,
        spawn,
        proc_kill,
        state_put,
        state_get,
        node_adopt,
        write_set_timed,
        tree_link_open,
        tree_link_attach,
        tree_link_send,
        tree_link_recv,
        tree_link_fd,
        class_nodes,
        provider_register,
        setting_set,
        report_config,
        report_config_rejected,
        wake_fd,
        call,
        subscribe,
        object_api,
        set_write_stage,
        node_effects_serial,
        take_notices,
        next_timer,
        operation_begin,
        operation_finish,
        export_register,
        config_block,
        on_config,
        export_call,
        hook_input,
        hook_hit_test,
        hook_frame,
        protocol_serve,
        protocol_send,
        protocol_post_error,
        event_subscribe,
        event_emit,
        protocol_create,
        #[cfg(feature = "next-minor")]
        uptime_ms,
    }
}

// ---- helpers -------------------------------------------------------------------------------------------------------------------

/// Runs `body`, turning a panic into `on_panic` and a last error: a panic must not cross the `extern "C"` boundary.
pub(crate) fn guard<T>(on_panic: T, what: &str, body: impl FnOnce() -> T) -> T {
    client::discard_pending();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or_else(|_| {
        client::set_last_error(format!("E_PANIC: the bridge panicked in {what}"));
        on_panic
    })
}

/// `Ok` for the context of this program's generation, else the code a stale handle gets.
pub(crate) fn check_ctx(ctx: GnoblinCtx, what: &str) -> Result<(), i32> {
    match client::shared() {
        None => Err(refuse(abi::E_LOAD, "the program is not connected to the compositor")),
        Some(shared) if shared.ctx == ctx => Ok(()),
        Some(_) => Err(refuse(
            abi::E_STALE,
            format!("{what}: {ctx:#x} is not this program's context"),
        )),
    }
}

/// The `len` bytes at `ptr`.
///
/// # Safety
///
/// `ptr` is null or readable for `len` bytes.
pub(crate) unsafe fn bytes(ptr: *const u8, len: usize) -> Vec<u8> {
    // SAFETY: forwarded.
    unsafe { raw::bytes_at(ptr, len) }
}

/// The values at `args`, with closures handed over as the call's.
///
/// # Safety
///
/// `args` is null (with `n` zero) or `n` well-formed values.
pub(crate) unsafe fn values(args: *const GnoblinValue, n: usize) -> Result<Vec<Value>, i32> {
    // SAFETY: forwarded.
    unsafe { raw::values_from_raw(args, n, &ProgramClosures) }.map_err(|error| refuse(abi::E_TYPE, error))
}

/// The one value at `value`.
///
/// # Safety
///
/// `value` is null or a well-formed value.
pub(crate) unsafe fn value(value: *const GnoblinValue) -> Result<Value, i32> {
    // SAFETY: forwarded.
    match unsafe { value.as_ref() } {
        // SAFETY: forwarded.
        Some(value) => {
            unsafe { raw::value_from_raw(value, &ProgramClosures) }.map_err(|error| refuse(abi::E_TYPE, error))
        }
        None => Err(refuse(abi::E_ERR, "a null value")),
    }
}

/// The registration in a reply's out-parameters, zero when the call failed.
fn reg_of(reply: &Reply) -> GnoblinReg {
    if reply.rc < 0 {
        return 0;
    }
    reply.reader().u64().unwrap_or(0)
}

/// Hands `callback` over with a call of `op` whose other arguments `rest` writes, and returns the registration.
pub(crate) fn register(
    ctx: GnoblinCtx,
    what: &str,
    op: u16,
    callback: Callback,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    rest: impl FnOnce(&mut Writer),
) -> GnoblinReg {
    guard(0, what, || {
        if check_ctx(ctx, what).is_err() {
            return 0;
        }
        let id = client::hand_over(Local {
            callback,
            user: user as usize,
            drop_user,
        });
        let mut w = Writer::new();
        w.u64(id);
        rest(&mut w);
        reg_of(&client::call(op, w, |reply| reg_of(reply) != 0))
    })
}

/// Writes `value` through `out` by the size convention: at most the `size` the caller set (zero means the whole struct), then `size`
/// is set to what was written.
///
/// # Safety
///
/// `out` is null or a writable struct starting with a `u32` size that is at least that many bytes.
pub(crate) unsafe fn write_sized<T: Copy>(out: *mut T, value: T) -> i32 {
    if out.is_null() {
        return refuse(abi::E_ERR, "a null output pointer");
    }
    // SAFETY: `out` starts with its `u32` size, by the caller's guarantee.
    let asked = unsafe { *out.cast::<u32>() } as usize;
    let len = if asked == 0 {
        size_of::<T>()
    } else {
        asked.min(size_of::<T>())
    };
    // SAFETY: `len` bytes of `value` are read and `len` bytes of `out` are writable.
    unsafe {
        core::ptr::copy_nonoverlapping(core::ptr::from_ref(&value).cast::<u8>(), out.cast::<u8>(), len);
        *out.cast::<u32>() = len as u32;
    }
    abi::E_OK
}

/// Writes `value` through `out` when it is not null.
///
/// # Safety
///
/// `out` is null or writable.
pub(crate) unsafe fn put<T>(out: *mut T, value: T) -> i32 {
    // SAFETY: forwarded.
    match unsafe { out.as_mut() } {
        Some(out) => {
            *out = value;
            abi::E_OK
        }
        None => refuse(abi::E_ERR, "a null output pointer"),
    }
}

/// What the table lent last on this thread, kept until the next lend replaces it.
#[derive(Default)]
struct Lent {
    value: Option<(Box<Value>, Arena)>,
    nodes: Vec<u64>,
    text: Vec<u8>,
}

/// What the catalog described, kept for the life of the process as the catalog's own storage is.
#[derive(Default)]
struct Interned {
    members: HashMap<(u32, u32, u32), ArgsOf>,
    infos: HashMap<u64, PathAndState>,
}

/// A member's argument kinds and names.
type ArgsOf = (Box<[u32]>, Box<[u8]>);

/// A generation's module path and state directory.
type PathAndState = (Box<[u8]>, Box<[u8]>);

thread_local! {
    static LENT: RefCell<Lent> = RefCell::new(Lent::default());
    static INTERNED: RefCell<Interned> = RefCell::new(Interned::default());
}

/// Lends `value` through `out`, valid until the next lend on this thread.
pub(crate) fn lend(value: Value, out: &mut GnoblinValue) {
    let boxed = Box::new(value);
    let arena = Arena::new();
    *out = raw::value_to_raw(&boxed, &arena, &ProgramClosures).unwrap_or_else(|_| raw::none_value());
    // The previous lend is dropped after the slot holds the new one.
    let previous = LENT.with(|lent| lent.borrow_mut().value.replace((boxed, arena)));
    drop(previous);
}

/// A buffer the caller frees with `buf_free`.
fn buffer(bytes: Vec<u8>) -> GnoblinBuf {
    let mut bytes = std::mem::ManuallyDrop::new(bytes);
    GnoblinBuf {
        ptr: bytes.as_mut_ptr(),
        len: bytes.len(),
        cap: bytes.capacity(),
    }
}

/// Bytes the caller owns, freed with `value_free`.
fn owned_bytes(bytes: Vec<u8>) -> (*const c_void, usize) {
    let boxed: Box<[u8]> = bytes.into_boxed_slice();
    let len = boxed.len();
    (Box::into_raw(boxed).cast::<u8>().cast_const().cast(), len)
}

fn interned_member(member: Member, class: u32) -> GnoblinMember {
    INTERNED.with(|interned| {
        let mut interned = interned.borrow_mut();
        let (kinds, names) = interned
            .members
            .entry((class, member.kind, member.id))
            .or_insert_with(|| {
                (
                    member.arg_kinds.clone().into_boxed_slice(),
                    member.arg_names.clone().into_boxed_slice(),
                )
            });
        GnoblinMember {
            size: size_of::<GnoblinMember>() as u32,
            id: member.id,
            kind: member.kind,
            value_kind: member.value_kind,
            flags: member.flags,
            arg_count: u32::try_from(kinds.len()).unwrap_or(u32::MAX),
            arg_kinds: kinds.as_ptr(),
            arg_names: raw::str_of(names),
        }
    })
}

/// Reads an out-parameter, or fails the call with `E_ERR` when the host's reply is short.
fn read_out<'a, T>(
    reply: &'a Reply,
    read: impl FnOnce(&mut Reader<'a>) -> crate::bridge::wire::Res<T>,
) -> Result<T, i32> {
    read(&mut reply.reader())
        .map_err(|error| refuse(abi::E_ERR, format!("the compositor's reply is malformed: {error}")))
}

/// The refusal of a function a program plugin cannot use.
fn native_only(what: &str) -> i32 {
    refuse(
        abi::E_UNSUPPORTED,
        format!(
            "{what} runs plugin code inside the compositor, and a program plugin runs in its own process: use a native plugin"
        ),
    )
}

// ---- context and log -----------------------------------------------------------------------------------------------------------

unsafe extern "C" fn ctx_info(ctx: GnoblinCtx, out: *mut GnoblinCtxInfo) -> i32 {
    guard(abi::E_PANIC, "ctx_info", || {
        if let Err(code) = check_ctx(ctx, "ctx_info") {
            return code;
        }
        let reply = client::call_rc(op::CTX_INFO, Writer::new());
        if reply.rc < 0 {
            return reply.rc;
        }
        let info = read_out(&reply, |r| Ok((r.u64()?, r.u32()?, r.u32()?, r.bytes()?, r.bytes()?)));
        let Ok((generation, reload_count, isolate, path, state)) = info else {
            return abi::E_ERR;
        };
        let info = INTERNED.with(|interned| {
            let mut interned = interned.borrow_mut();
            let (path, state) = interned
                .infos
                .entry(generation)
                .or_insert_with(|| (path.into_boxed_slice(), state.into_boxed_slice()));
            GnoblinCtxInfo {
                size: size_of::<GnoblinCtxInfo>() as u32,
                generation,
                reload_count,
                isolate,
                module_path: raw::str_of(path),
                state_dir: raw::str_of(state),
            }
        });
        // SAFETY: the caller passes a writable struct that starts with its size.
        unsafe { write_sized(out, info) }
    })
}

unsafe extern "C" fn log(ctx: GnoblinCtx, level: u32, msg: *const u8, len: usize) -> i32 {
    guard(abi::E_PANIC, "log", || {
        let mut w = Writer::new();
        // SAFETY: the caller lends `len` bytes at `msg`.
        w.u64(ctx).u32(level).bytes(&unsafe { bytes(msg, len) });
        client::send(&crate::bridge::wire::Message::Notify {
            op: op::LOG,
            args: w.finish(),
        });
        abi::E_OK
    })
}

unsafe extern "C" fn report_panic(ctx: GnoblinCtx, msg: *const u8, len: usize) -> i32 {
    guard(abi::E_PANIC, "report_panic", || {
        let mut w = Writer::new();
        // SAFETY: the caller lends `len` bytes at `msg`.
        w.u64(ctx).bytes(&unsafe { bytes(msg, len) });
        client::send(&crate::bridge::wire::Message::Notify {
            op: op::REPORT_PANIC,
            args: w.finish(),
        });
        abi::E_OK
    })
}

unsafe extern "C" fn set_last_error(_ctx: GnoblinCtx, msg: *const u8, len: usize) -> i32 {
    guard(abi::E_PANIC, "set_last_error", || {
        // SAFETY: the caller lends `len` bytes at `msg`.
        client::set_last_error(String::from_utf8_lossy(&unsafe { bytes(msg, len) }).into_owned());
        abi::E_OK
    })
}

unsafe extern "C" fn on_shutdown(
    ctx: GnoblinCtx,
    cb: GnoblinShutdownFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "on_shutdown",
        op::ON_SHUTDOWN,
        Callback::Shutdown(cb),
        user,
        drop_user,
        |_| {},
    )
}

unsafe extern "C" fn request_reload(ctx: GnoblinCtx) -> i32 {
    guard(abi::E_PANIC, "request_reload", || {
        let mut w = Writer::new();
        w.u64(ctx);
        client::send(&crate::bridge::wire::Message::Notify {
            op: op::REQUEST_RELOAD,
            args: w.finish(),
        });
        abi::E_OK
    })
}

unsafe extern "C" fn request_exit(ctx: GnoblinCtx, code: i32) -> i32 {
    guard(abi::E_PANIC, "request_exit", || {
        let mut w = Writer::new();
        w.u64(ctx).i32(code);
        client::send(&crate::bridge::wire::Message::Notify {
            op: op::REQUEST_EXIT,
            args: w.finish(),
        });
        abi::E_OK
    })
}

unsafe extern "C" fn buf_free(buf: *mut GnoblinBuf) -> i32 {
    guard(abi::E_PANIC, "buf_free", || {
        // SAFETY: the caller passes null or a buffer this table handed out.
        let Some(buf) = (unsafe { buf.as_mut() }) else {
            return abi::E_OK;
        };
        if !buf.ptr.is_null() {
            // SAFETY: `ptr`, `len` and `cap` are a `Vec<u8>`'s, from `buffer`, freed once: the pointer is cleared.
            drop(unsafe { Vec::from_raw_parts(buf.ptr, buf.len, buf.cap) });
        }
        *buf = GnoblinBuf {
            ptr: core::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        abi::E_OK
    })
}

unsafe extern "C" fn value_free(value: *mut GnoblinValue) -> i32 {
    guard(abi::E_PANIC, "value_free", || {
        // SAFETY: the caller passes null or a value this table handed out.
        let Some(value) = (unsafe { value.as_mut() }) else {
            return abi::E_OK;
        };
        if value.flags & abi::VALUE_OWNED != 0 && !value.ptr.is_null() {
            // SAFETY: an owned value's bytes are a boxed slice from `owned_bytes`, freed once: the pointer is cleared.
            drop(unsafe {
                Box::from_raw(core::ptr::slice_from_raw_parts_mut(
                    value.ptr.cast::<u8>().cast_mut(),
                    value.len,
                ))
            });
        }
        *value = raw::none_value();
        abi::E_OK
    })
}

// ---- the catalog ---------------------------------------------------------------------------------------------------------------

unsafe extern "C" fn catalog_class(ctx: GnoblinCtx, name: *const u8, len: usize) -> u32 {
    guard(0, "catalog_class", || {
        if check_ctx(ctx, "catalog_class").is_err() {
            return 0;
        }
        let mut w = Writer::new();
        // SAFETY: the caller lends `len` bytes at `name`.
        w.bytes(&unsafe { bytes(name, len) });
        let reply = client::call_rc(op::CATALOG_CLASS, w);
        if reply.rc < 0 {
            return 0;
        }
        read_out(&reply, Reader::u32).unwrap_or(0)
    })
}

unsafe extern "C" fn catalog_member(
    ctx: GnoblinCtx,
    class: u32,
    kind: u32,
    name: *const u8,
    len: usize,
    out: *mut GnoblinMember,
) -> i32 {
    guard(abi::E_PANIC, "catalog_member", || {
        if let Err(code) = check_ctx(ctx, "catalog_member") {
            return code;
        }
        let mut w = Writer::new();
        // SAFETY: the caller lends `len` bytes at `name`.
        w.u32(class).u32(kind).bytes(&unsafe { bytes(name, len) });
        let reply = client::call_rc(op::CATALOG_MEMBER, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        match read_out(&reply, Member::read) {
            // SAFETY: the caller passes a writable struct that starts with its size.
            Ok(member) => unsafe { write_sized(out, interned_member(member, class)) },
            Err(code) => code,
        }
    })
}

unsafe extern "C" fn catalog_each(
    ctx: GnoblinCtx,
    class: u32,
    kind: u32,
    cb: GnoblinMemberFn,
    user: *mut c_void,
) -> i32 {
    guard(abi::E_PANIC, "catalog_each", || {
        if let Err(code) = check_ctx(ctx, "catalog_each") {
            return code;
        }
        let mut w = Writer::new();
        w.u32(class).u32(kind);
        let reply = client::call_rc(op::CATALOG_EACH, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        let members = read_out(&reply, |r| {
            let count = r.u32()?;
            (0..count)
                .map(|_| Member::read(r))
                .collect::<crate::bridge::wire::Res<Vec<_>>>()
        });
        let Ok(members) = members else {
            return abi::E_ERR;
        };
        for member in members {
            let raw = interned_member(member, class);
            // SAFETY: the plugin's walk function with its `user` and a member that lives for the call.
            let stop = unsafe { cb(user, &raw const raw) };
            if stop != 0 {
                return stop;
            }
        }
        abi::E_OK
    })
}

// ---- signals and the loop ------------------------------------------------------------------------------------------------------

unsafe extern "C" fn on_signal(
    ctx: GnoblinCtx,
    node: GnoblinNode,
    class: u32,
    signal: u32,
    cb: GnoblinEventFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "on_signal",
        op::ON_SIGNAL,
        Callback::Event(cb),
        user,
        drop_user,
        |w| {
            w.u64(node).u32(class).u32(signal);
        },
    )
}

/// A call that names only a handle and answers with a code.
fn handle_call(ctx: Option<GnoblinCtx>, what: &str, op: u16, handle: u64) -> i32 {
    guard(abi::E_PANIC, what, || {
        if let Some(ctx) = ctx
            && let Err(code) = check_ctx(ctx, what)
        {
            return code;
        }
        let mut w = Writer::new();
        w.u64(handle);
        client::call_rc(op, w).rc
    })
}

unsafe extern "C" fn remove(reg: GnoblinReg) -> i32 {
    handle_call(None, "remove", op::REMOVE, reg)
}

unsafe extern "C" fn post(
    ctx: GnoblinCtx,
    f: GnoblinPostFn,
    user: *mut c_void,
    _drop_user: Option<GnoblinDropFn>,
) -> i32 {
    guard(abi::E_PANIC, "post", || {
        if let Err(code) = check_ctx(ctx, "post") {
            return code;
        }
        client::post(f, user)
    })
}

unsafe extern "C" fn dispatch(ctx: GnoblinCtx, timeout_ms: u32) -> i32 {
    guard(abi::E_PANIC, "dispatch", || {
        if let Err(code) = check_ctx(ctx, "dispatch") {
            return code;
        }
        client::dispatch(timeout_ms)
    })
}

unsafe extern "C" fn stats(ctx: GnoblinCtx, out: *mut GnoblinStats) -> i32 {
    guard(abi::E_PANIC, "stats", || {
        if let Err(code) = check_ctx(ctx, "stats") {
            return code;
        }
        let reply = client::call_rc(op::STATS, Writer::new());
        if reply.rc < 0 {
            return reply.rc;
        }
        let numbers = read_out(&reply, |r| Ok([r.u64()?, r.u64()?, r.u64()?, r.u64()?, r.u64()?]));
        let Ok([registrations, callbacks, panics, retired_generations, stale_calls]) = numbers else {
            return abi::E_ERR;
        };
        // SAFETY: the caller passes a writable struct that starts with its size.
        unsafe {
            write_sized(
                out,
                GnoblinStats {
                    size: size_of::<GnoblinStats>() as u32,
                    reserved: 0,
                    registrations,
                    callbacks,
                    panics,
                    retired_generations,
                    stale_calls,
                },
            )
        }
    })
}

// ---- the tree ------------------------------------------------------------------------------------------------------------------

/// A call with plain arguments that answers a code and, on success, one `u64` written through `out`.
fn call_u64(ctx: GnoblinCtx, what: &str, op: u16, args: impl FnOnce(&mut Writer), out: *mut u64) -> i32 {
    guard(abi::E_PANIC, what, || {
        if let Err(code) = check_ctx(ctx, what) {
            return code;
        }
        let mut w = Writer::new();
        args(&mut w);
        let reply = client::call_rc(op, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        match read_out(&reply, Reader::u64) {
            // SAFETY: the caller passes a writable `u64`.
            Ok(value) => match unsafe { put(out, value) } {
                abi::E_OK => reply.rc,
                code => code,
            },
            Err(code) => code,
        }
    })
}

/// A call with plain arguments that answers a code alone.
fn call_code(ctx: GnoblinCtx, what: &str, op: u16, args: impl FnOnce(&mut Writer)) -> i32 {
    guard(abi::E_PANIC, what, || {
        if let Err(code) = check_ctx(ctx, what) {
            return code;
        }
        let mut w = Writer::new();
        args(&mut w);
        client::call_rc(op, w).rc
    })
}

unsafe extern "C" fn tree_attach(ctx: GnoblinCtx, mode: u32) -> i32 {
    call_code(ctx, "tree_attach", op::TREE_ATTACH, |w| {
        w.u32(mode);
    })
}

unsafe extern "C" fn tree_root(ctx: GnoblinCtx, out: *mut GnoblinNode) -> i32 {
    call_u64(ctx, "tree_root", op::TREE_ROOT, |_| {}, out)
}

unsafe extern "C" fn node_exists(ctx: GnoblinCtx, node: GnoblinNode) -> i32 {
    call_code(ctx, "node_exists", op::NODE_EXISTS, |w| {
        w.u64(node);
    })
}

unsafe extern "C" fn node_class(ctx: GnoblinCtx, node: GnoblinNode) -> u32 {
    guard(0, "node_class", || {
        if check_ctx(ctx, "node_class").is_err() {
            return 0;
        }
        let mut w = Writer::new();
        w.u64(node);
        let reply = client::call_rc(op::NODE_CLASS, w);
        if reply.rc < 0 {
            return 0;
        }
        read_out(&reply, Reader::u32).unwrap_or(0)
    })
}

unsafe extern "C" fn node_parent(ctx: GnoblinCtx, node: GnoblinNode, out: *mut GnoblinNode) -> i32 {
    call_u64(
        ctx,
        "node_parent",
        op::NODE_PARENT,
        |w| {
            w.u64(node);
        },
        out,
    )
}

/// A call that answers a list of node ids, lent through `out` until the next lend.
fn call_nodes(ctx: GnoblinCtx, what: &str, op: u16, args: impl FnOnce(&mut Writer), out: *mut GnoblinNodes) -> i32 {
    guard(abi::E_PANIC, what, || {
        if let Err(code) = check_ctx(ctx, what) {
            return code;
        }
        let mut w = Writer::new();
        args(&mut w);
        let reply = client::call_rc(op, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        let nodes = match read_out(&reply, Reader::u64s) {
            Ok(nodes) => nodes,
            Err(code) => return code,
        };
        let lent = LENT.with(|lent| {
            let mut lent = lent.borrow_mut();
            lent.nodes = nodes;
            GnoblinNodes {
                ptr: lent.nodes.as_ptr(),
                len: lent.nodes.len(),
            }
        });
        // SAFETY: the caller passes a writable `GnoblinNodes`.
        unsafe { put(out, lent) }
    })
}

unsafe extern "C" fn node_children(ctx: GnoblinCtx, node: GnoblinNode, out: *mut GnoblinNodes) -> i32 {
    call_nodes(
        ctx,
        "node_children",
        op::NODE_CHILDREN,
        |w| {
            w.u64(node);
        },
        out,
    )
}

unsafe extern "C" fn node_get(ctx: GnoblinCtx, node: GnoblinNode, prop: u32, out: *mut GnoblinValue) -> i32 {
    guard(abi::E_PANIC, "node_get", || {
        if let Err(code) = check_ctx(ctx, "node_get") {
            return code;
        }
        // SAFETY: the caller passes a writable value.
        let Some(out) = (unsafe { out.as_mut() }) else {
            return refuse(abi::E_ERR, "node_get: a null output pointer");
        };
        let mut w = Writer::new();
        w.u64(node).u32(prop);
        let reply = client::call_rc(op::NODE_GET, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        let value = match read_out(&reply, Reader::value) {
            Ok(value) => value,
            Err(code) => return code,
        };
        // Text and bytes are the caller's, freed with `value_free`; a list is lent.
        let owned = |kind: u32, bytes: Vec<u8>| {
            let (ptr, len) = owned_bytes(bytes);
            GnoblinValue {
                size: size_of::<GnoblinValue>() as u32,
                kind,
                flags: abi::VALUE_OWNED,
                reserved: 0,
                bits: 0,
                ptr,
                len,
            }
        };
        match value {
            Value::Text(text) => *out = owned(abi::VALUE_TEXT, text),
            Value::Secret(text) => *out = owned(abi::VALUE_SECRET, text),
            Value::Bytes(bytes) => *out = owned(abi::VALUE_BYTES, bytes),
            other => lend(other, out),
        }
        reply.rc
    })
}

unsafe extern "C" fn class_name(ctx: GnoblinCtx, class: u32, out: *mut GnoblinStr) -> i32 {
    guard(abi::E_PANIC, "class_name", || {
        if let Err(code) = check_ctx(ctx, "class_name") {
            return code;
        }
        let mut w = Writer::new();
        w.u32(class);
        let reply = client::call_rc(op::CLASS_NAME, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        let name = match read_out(&reply, Reader::bytes) {
            Ok(name) => name,
            Err(code) => return code,
        };
        let lent = LENT.with(|lent| {
            let mut lent = lent.borrow_mut();
            lent.text = name;
            raw::str_of(&lent.text)
        });
        // SAFETY: the caller passes a writable string.
        unsafe { put(out, lent) }
    })
}

unsafe extern "C" fn write_create(ctx: GnoblinCtx, class: u32, out: *mut GnoblinNode) -> i32 {
    call_u64(
        ctx,
        "write_create",
        op::WRITE_CREATE,
        |w| {
            w.u32(class);
        },
        out,
    )
}

unsafe extern "C" fn write_destroy(ctx: GnoblinCtx, node: GnoblinNode) -> i32 {
    call_code(ctx, "write_destroy", op::WRITE_DESTROY, |w| {
        w.u64(node);
    })
}

unsafe extern "C" fn write_insert(ctx: GnoblinCtx, parent: GnoblinNode, node: GnoblinNode, index: i64) -> i32 {
    call_code(ctx, "write_insert", op::WRITE_INSERT, |w| {
        w.u64(parent).u64(node).i64(index);
    })
}

unsafe extern "C" fn write_set(
    ctx: GnoblinCtx,
    node: GnoblinNode,
    prop: u32,
    value: *const GnoblinValue,
    seconds: f64,
) -> i32 {
    guard(abi::E_PANIC, "write_set", || {
        if let Err(code) = check_ctx(ctx, "write_set") {
            return code;
        }
        // SAFETY: the caller lends a well-formed value.
        let value = match unsafe { self::value(value) } {
            Ok(value) => value,
            Err(code) => return code,
        };
        let mut w = Writer::new();
        w.u64(node).u32(prop).value(&value).f64(seconds);
        client::call_rc(op::WRITE_SET, w).rc
    })
}

/// An optional callback with its `user`, ready to hand over.
fn local(callback: Option<Callback>, user: *mut c_void, drop_user: Option<GnoblinDropFn>) -> Option<Local> {
    callback.map(|callback| Local {
        callback,
        user: user as usize,
        drop_user,
    })
}

/// A call with values, an optional answer callback and a pending handle written through `out`.
fn call_pending(
    ctx: GnoblinCtx,
    what: &str,
    op: u16,
    args: impl FnOnce(&mut Writer) -> Result<(), i32>,
    callback: Option<Local>,
    out: *mut GnoblinPending,
) -> i32 {
    guard(abi::E_PANIC, what, || {
        if let Err(code) = check_ctx(ctx, what) {
            return code;
        }
        let mut w = Writer::new();
        if let Err(code) = args(&mut w) {
            return code;
        }
        w.u64(callback.map_or(0, client::hand_over));
        let reply = client::call_rc(op, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        let pending = read_out(&reply, Reader::u64).unwrap_or(0);
        if !out.is_null() {
            // SAFETY: the caller passes null or a writable handle.
            unsafe { *out = pending };
        }
        reply.rc
    })
}

unsafe extern "C" fn write_call(
    ctx: GnoblinCtx,
    node: GnoblinNode,
    method: u32,
    args: *const GnoblinValue,
    n_args: usize,
    cb: Option<GnoblinAnswerFn>,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    out: *mut GnoblinPending,
) -> i32 {
    call_pending(
        ctx,
        "write_call",
        op::WRITE_CALL,
        |w| {
            // SAFETY: the caller lends `n_args` values.
            let values = unsafe { values(args, n_args) }?;
            w.u64(node).u32(method).values(&values);
            Ok(())
        },
        local(cb.map(Callback::Answer), user, drop_user),
        out,
    )
}

unsafe extern "C" fn flush(
    ctx: GnoblinCtx,
    cb: Option<GnoblinAnswerFn>,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    out: *mut GnoblinPending,
) -> i32 {
    call_pending(
        ctx,
        "flush",
        op::FLUSH,
        |_| Ok(()),
        local(cb.map(Callback::Answer), user, drop_user),
        out,
    )
}

unsafe extern "C" fn cancel(pending: GnoblinPending) -> i32 {
    handle_call(None, "cancel", op::CANCEL, pending)
}

// ---- events ----------------------------------------------------------------------------------------------------------------------

unsafe extern "C" fn on_change(
    ctx: GnoblinCtx,
    node: GnoblinNode,
    class: u32,
    prop: u32,
    cb: GnoblinNodeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "on_change",
        op::ON_CHANGE,
        Callback::Node(cb),
        user,
        drop_user,
        |w| {
            w.u64(node).u32(class).u32(prop);
        },
    )
}

unsafe extern "C" fn on_node_created(
    ctx: GnoblinCtx,
    class: u32,
    cb: GnoblinNodeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "on_node_created",
        op::ON_NODE_CREATED,
        Callback::Node(cb),
        user,
        drop_user,
        |w| {
            w.u32(class);
        },
    )
}

unsafe extern "C" fn on_node_destroyed(
    ctx: GnoblinCtx,
    class: u32,
    cb: GnoblinNodeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "on_node_destroyed",
        op::ON_NODE_DESTROYED,
        Callback::Node(cb),
        user,
        drop_user,
        |w| {
            w.u32(class);
        },
    )
}

// ---- claims, timers, processes, state ----------------------------------------------------------------------------------------

unsafe extern "C" fn claim(
    ctx: GnoblinCtx,
    seat: GnoblinNode,
    spec: *const GnoblinClaim,
    cb: Option<GnoblinClaimFn>,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    guard(0, "claim", || {
        if check_ctx(ctx, "claim").is_err() {
            return 0;
        }
        // SAFETY: the caller lends a readable claim.
        let Some(spec) = (unsafe { spec.as_ref() }) else {
            refuse(abi::E_ERR, "claim: a null claim");
            return 0;
        };
        // SAFETY: as above.
        let spec = unsafe { raw::claim_from_raw(spec) };
        let mut w = Writer::new();
        w.u64(local(cb.map(Callback::Claim), user, drop_user).map_or(0, client::hand_over))
            .u64(seat);
        spec.write(&mut w);
        reg_of(&client::call(op::CLAIM, w, |reply| reg_of(reply) != 0))
    })
}

unsafe extern "C" fn timer_add(
    ctx: GnoblinCtx,
    ms: u32,
    repeat: u32,
    cb: GnoblinTimerFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "timer_add",
        op::TIMER_ADD,
        Callback::Timer(cb),
        user,
        drop_user,
        |w| {
            w.u32(ms).u32(repeat);
        },
    )
}

unsafe extern "C" fn spawn(
    ctx: GnoblinCtx,
    argv: *const GnoblinStr,
    n_argv: usize,
    options: *const GnoblinSpawn,
    on_exit: Option<GnoblinExitFn>,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    out: *mut GnoblinProc,
) -> i32 {
    call_pending(
        ctx,
        "spawn",
        op::SPAWN,
        |w| {
            // SAFETY: the caller lends `n_argv` strings.
            let argv = unsafe { raw::slice_at(argv, n_argv) };
            w.u32(u32::try_from(argv.len()).unwrap_or(u32::MAX));
            for arg in &argv {
                // SAFETY: each string is readable for its length.
                w.bytes(&unsafe { raw::str_bytes(arg) });
            }
            // SAFETY: the caller lends null or readable options.
            match unsafe { options.as_ref() } {
                Some(options) => {
                    w.u8(1);
                    // SAFETY: as above.
                    unsafe { raw::spawn_from_raw(options) }.write(w);
                }
                None => {
                    w.u8(0);
                }
            }
            Ok(())
        },
        local(on_exit.map(Callback::Exit), user, drop_user),
        out,
    )
}

unsafe extern "C" fn proc_kill(ctx: GnoblinCtx, process: GnoblinProc, signal: *const u8, len: usize) -> i32 {
    call_code(ctx, "proc_kill", op::PROC_KILL, |w| {
        // SAFETY: the caller lends `len` bytes at `signal`.
        w.u64(process).bytes(&unsafe { bytes(signal, len) });
    })
}

unsafe extern "C" fn state_put(
    ctx: GnoblinCtx,
    key: *const u8,
    key_len: usize,
    data: *const u8,
    len: usize,
    version: u32,
) -> i32 {
    call_code(ctx, "state_put", op::STATE_PUT, |w| {
        // SAFETY: the caller lends both byte ranges.
        w.bytes(&unsafe { bytes(key, key_len) })
            .bytes(&unsafe { bytes(data, len) })
            .u32(version);
    })
}

unsafe extern "C" fn state_get(
    ctx: GnoblinCtx,
    key: *const u8,
    key_len: usize,
    out: *mut GnoblinBuf,
    version: *mut u32,
) -> i32 {
    guard(abi::E_PANIC, "state_get", || {
        if let Err(code) = check_ctx(ctx, "state_get") {
            return code;
        }
        let mut w = Writer::new();
        // SAFETY: the caller lends `key_len` bytes at `key`.
        w.bytes(&unsafe { bytes(key, key_len) });
        let reply = client::call_rc(op::STATE_GET, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        let (data, kept) = match read_out(&reply, |r| Ok((r.bytes()?, r.u32()?))) {
            Ok(read) => read,
            Err(code) => return code,
        };
        if !version.is_null() {
            // SAFETY: the caller passes null or a writable `u32`.
            unsafe { *version = kept };
        }
        // SAFETY: the caller passes a writable buffer.
        unsafe { put(out, buffer(data)) }
    })
}

unsafe extern "C" fn node_adopt(
    ctx: GnoblinCtx,
    class: u32,
    name: *const u8,
    name_len: usize,
    flags: u32,
    out: *mut GnoblinNode,
) -> i32 {
    call_u64(
        ctx,
        "node_adopt",
        op::NODE_ADOPT,
        |w| {
            // SAFETY: the caller lends `name_len` bytes at `name`.
            w.u32(class).bytes(&unsafe { bytes(name, name_len) }).u32(flags);
        },
        out,
    )
}

unsafe extern "C" fn write_set_timed(
    ctx: GnoblinCtx,
    node: GnoblinNode,
    prop: u32,
    value: *const GnoblinValue,
    timing: *const GnoblinTiming,
) -> i32 {
    guard(abi::E_PANIC, "write_set_timed", || {
        if let Err(code) = check_ctx(ctx, "write_set_timed") {
            return code;
        }
        // SAFETY: the caller lends a well-formed value.
        let value = match unsafe { self::value(value) } {
            Ok(value) => value,
            Err(code) => return code,
        };
        // SAFETY: the caller lends a readable timing.
        let Some(timing) = (unsafe { timing.as_ref() }) else {
            return refuse(abi::E_ERR, "write_set_timed: a null timing");
        };
        let mut w = Writer::new();
        w.u64(node).u32(prop).value(&value);
        // SAFETY: as above.
        unsafe { raw::timing_from_raw(timing) }.write(&mut w);
        client::call_rc(op::WRITE_SET_TIMED, w).rc
    })
}

// ---- the unused slots ----------------------------------------------------------------------------------------------------------

unsafe extern "C" fn tree_link_open(_ctx: GnoblinCtx, _mode: u32) -> i32 {
    abi::E_UNSUPPORTED
}

unsafe extern "C" fn tree_link_attach(_ctx: GnoblinCtx, _version: u64) -> i32 {
    abi::E_UNSUPPORTED
}

unsafe extern "C" fn tree_link_send(_ctx: GnoblinCtx, _bytes: *const u8, _len: usize) -> i32 {
    abi::E_UNSUPPORTED
}

unsafe extern "C" fn tree_link_recv(_ctx: GnoblinCtx, _out: *mut GnoblinBuf) -> i32 {
    abi::E_UNSUPPORTED
}

unsafe extern "C" fn tree_link_fd(_ctx: GnoblinCtx) -> i32 {
    -1
}

unsafe extern "C" fn class_nodes(ctx: GnoblinCtx, class: u32, out: *mut GnoblinNodes) -> i32 {
    call_nodes(
        ctx,
        "class_nodes",
        op::CLASS_NODES,
        |w| {
            w.u32(class);
        },
        out,
    )
}

unsafe extern "C" fn provider_register(
    _ctx: GnoblinCtx,
    _kind: u32,
    _vtable: *const c_void,
    _user: *mut c_void,
    _drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    native_only("provider_register");
    0
}

unsafe extern "C" fn setting_set(ctx: GnoblinCtx, key: *const u8, key_len: usize, value: *const GnoblinValue) -> i32 {
    guard(abi::E_PANIC, "setting_set", || {
        if let Err(code) = check_ctx(ctx, "setting_set") {
            return code;
        }
        // SAFETY: the caller lends a well-formed value.
        let value = match unsafe { self::value(value) } {
            Ok(value) => value,
            Err(code) => return code,
        };
        let mut w = Writer::new();
        // SAFETY: the caller lends `key_len` bytes at `key`.
        w.bytes(&unsafe { bytes(key, key_len) }).value(&value);
        client::call_rc(op::SETTING_SET, w).rc
    })
}

unsafe extern "C" fn report_config(ctx: GnoblinCtx, revision: u64, document: *const u8, len: usize) -> i32 {
    call_code(ctx, "report_config", op::REPORT_CONFIG, |w| {
        // SAFETY: the caller lends `len` bytes at `document`.
        w.u64(revision).bytes(&unsafe { bytes(document, len) });
    })
}

unsafe extern "C" fn report_config_rejected(ctx: GnoblinCtx, revision: u64, reason: *const u8, len: usize) -> i32 {
    call_code(ctx, "report_config_rejected", op::REPORT_CONFIG_REJECTED, |w| {
        // SAFETY: the caller lends `len` bytes at `reason`.
        w.u64(revision).bytes(&unsafe { bytes(reason, len) });
    })
}

unsafe extern "C" fn wake_fd(ctx: GnoblinCtx) -> i32 {
    guard(abi::E_PANIC, "wake_fd", || {
        if let Err(code) = check_ctx(ctx, "wake_fd") {
            return code;
        }
        match client::wake_fd() {
            Ok(fd) => std::os::fd::IntoRawFd::into_raw_fd(fd),
            Err(text) => refuse(abi::E_ERR, format!("wake_fd: {text}")),
        }
    })
}

unsafe extern "C" fn call(
    ctx: GnoblinCtx,
    object: u64,
    class: u32,
    method: u32,
    args: *const GnoblinValue,
    n_args: usize,
    cb: Option<GnoblinAnswerFn>,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    out: *mut GnoblinPending,
) -> i32 {
    call_pending(
        ctx,
        "call",
        op::CALL,
        |w| {
            // SAFETY: the caller lends `n_args` values.
            let values = unsafe { values(args, n_args) }?;
            w.u64(object).u32(class).u32(method).values(&values);
            Ok(())
        },
        local(cb.map(Callback::Answer), user, drop_user),
        out,
    )
}

unsafe extern "C" fn subscribe(
    ctx: GnoblinCtx,
    class: u32,
    signal: u32,
    cb: GnoblinEventFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "subscribe",
        op::SUBSCRIBE,
        Callback::Event(cb),
        user,
        drop_user,
        |w| {
            w.u32(class).u32(signal);
        },
    )
}

/// The object table of `namespace` for this program, after the host opened the namespace for the generation.
pub(crate) fn open_namespace(ctx: GnoblinCtx, namespace: &[u8]) -> Result<&'static GnoblinObjectApi, i32> {
    check_ctx(ctx, "object_api")?;
    let Some(index) = crate::bridge::wire::NAMESPACES
        .iter()
        .position(|known| known.as_bytes() == namespace)
    else {
        return Err(refuse(
            abi::E_NO_SUCH_MEMBER,
            format!(
                "object_api: the bridge serves {}, not `{}`",
                crate::bridge::wire::NAMESPACES.join(", "),
                String::from_utf8_lossy(namespace)
            ),
        ));
    };
    let mut w = Writer::new();
    w.u8(index as u8);
    let reply = client::call_rc(op::OBJECT_API, w);
    if reply.rc < 0 {
        return Err(reply.rc);
    }
    let shared = client::shared().ok_or(abi::E_LOAD)?;
    Ok(&shared.objects[index])
}

unsafe extern "C" fn object_api(ctx: GnoblinCtx, namespace: GnoblinStr, out: *mut *const GnoblinObjectApi) -> i32 {
    guard(abi::E_PANIC, "object_api", || {
        // SAFETY: the caller lends the namespace's bytes.
        let name = unsafe { raw::str_bytes(&namespace) };
        match open_namespace(ctx, &name) {
            // SAFETY: the caller passes a writable pointer.
            Ok(table) => unsafe { put(out, core::ptr::from_ref(table)) },
            Err(code) => code,
        }
    })
}

unsafe extern "C" fn set_write_stage(
    _ctx: GnoblinCtx,
    stage: Option<GnoblinWriteStageFn>,
    _peek: Option<GnoblinWriteStagePeekFn>,
    _user: *mut c_void,
) -> i32 {
    // Clearing never fails, as in process.
    if stage.is_none() {
        return abi::E_OK;
    }
    native_only("set_write_stage")
}

unsafe extern "C" fn node_effects_serial(ctx: GnoblinCtx, node: GnoblinNode, out: *mut u64) -> i32 {
    call_u64(
        ctx,
        "node_effects_serial",
        op::NODE_EFFECTS_SERIAL,
        |w| {
            w.u64(node);
        },
        out,
    )
}

/// A call that answers bytes in a buffer the caller frees.
fn call_buffer(
    ctx: GnoblinCtx,
    what: &str,
    op: u16,
    args: impl FnOnce(&mut Writer) -> Result<(), i32>,
    out: *mut GnoblinBuf,
) -> i32 {
    guard(abi::E_PANIC, what, || {
        if let Err(code) = check_ctx(ctx, what) {
            return code;
        }
        let mut w = Writer::new();
        if let Err(code) = args(&mut w) {
            return code;
        }
        let reply = client::call_rc(op, w);
        if reply.rc < 0 {
            return reply.rc;
        }
        match read_out(&reply, Reader::bytes) {
            // SAFETY: the caller passes a writable buffer.
            Ok(data) => unsafe { put(out, buffer(data)) },
            Err(code) => code,
        }
    })
}

unsafe extern "C" fn take_notices(ctx: GnoblinCtx, out: *mut GnoblinBuf) -> i32 {
    call_buffer(ctx, "take_notices", op::TAKE_NOTICES, |_| Ok(()), out)
}

unsafe extern "C" fn next_timer(ctx: GnoblinCtx, out: *mut u64) -> i32 {
    call_u64(ctx, "next_timer", op::NEXT_TIMER, |_| {}, out)
}

unsafe extern "C" fn operation_begin(ctx: GnoblinCtx, out: *mut u64) -> i32 {
    call_u64(ctx, "operation_begin", op::OPERATION_BEGIN, |_| {}, out)
}

unsafe extern "C" fn operation_finish(ctx: GnoblinCtx, operation: u64, code: GnoblinStr, words: GnoblinStr) -> i32 {
    call_code(ctx, "operation_finish", op::OPERATION_FINISH, |w| {
        // SAFETY: the caller lends both strings.
        w.u64(operation)
            .bytes(&unsafe { raw::str_bytes(&code) })
            .bytes(&unsafe { raw::str_bytes(&words) });
    })
}

unsafe extern "C" fn export_register(
    ctx: GnoblinCtx,
    name: GnoblinStr,
    invoke: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    // SAFETY: the caller lends the name's bytes.
    let name = unsafe { raw::str_bytes(&name) };
    register(
        ctx,
        "export_register",
        op::EXPORT_REGISTER,
        Callback::Invoke(invoke),
        user,
        drop_user,
        |w| {
            w.bytes(&name);
        },
    )
}

unsafe extern "C" fn config_block(ctx: GnoblinCtx, out: *mut GnoblinBuf) -> i32 {
    guard(abi::E_PANIC, "config_block", || {
        if let Err(code) = check_ctx(ctx, "config_block") {
            return code;
        }
        // SAFETY: the caller passes a writable buffer.
        unsafe { put(out, buffer(client::config_block())) }
    })
}

unsafe extern "C" fn on_config(
    ctx: GnoblinCtx,
    cb: GnoblinShutdownFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "on_config",
        op::ON_CONFIG,
        Callback::Config(cb),
        user,
        drop_user,
        |_| {},
    )
}

unsafe extern "C" fn export_call(
    ctx: GnoblinCtx,
    name: GnoblinStr,
    args: *const GnoblinValue,
    n_args: usize,
    out: *mut GnoblinBuf,
) -> i32 {
    call_buffer(
        ctx,
        "export_call",
        op::EXPORT_CALL,
        |w| {
            // SAFETY: the caller lends the name and `n_args` values.
            let (name, values) = unsafe { (raw::str_bytes(&name), values(args, n_args)?) };
            w.bytes(&name).values(&values);
            Ok(())
        },
        out,
    )
}

// ---- refused: plugin code on the compositor thread ------------------------------------------------------------------------------

unsafe extern "C" fn hook_input(
    _ctx: GnoblinCtx,
    _priority: i32,
    _cb: GnoblinInputHookFn,
    _user: *mut c_void,
    _drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    native_only("hook_input");
    0
}

unsafe extern "C" fn hook_hit_test(
    _ctx: GnoblinCtx,
    _priority: i32,
    _cb: GnoblinHitTestFn,
    _user: *mut c_void,
    _drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    native_only("hook_hit_test");
    0
}

unsafe extern "C" fn hook_frame(
    _ctx: GnoblinCtx,
    _output: GnoblinStr,
    _cb: GnoblinFrameHookFn,
    _user: *mut c_void,
    _drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    native_only("hook_frame");
    0
}

unsafe extern "C" fn protocol_serve(
    _ctx: GnoblinCtx,
    _xml: GnoblinStr,
    _global: GnoblinStr,
    _version: u32,
    _cb: GnoblinProtocolFn,
    _user: *mut c_void,
    _drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    native_only("protocol_serve");
    0
}

unsafe extern "C" fn protocol_send(
    _ctx: GnoblinCtx,
    _object: u64,
    _opcode: u32,
    _args: *const GnoblinProtocolArg,
    _n_args: usize,
) -> i32 {
    native_only("protocol_send")
}

unsafe extern "C" fn protocol_post_error(_ctx: GnoblinCtx, _object: u64, _code: u32, _message: GnoblinStr) -> i32 {
    native_only("protocol_post_error")
}

unsafe extern "C" fn protocol_create(_ctx: GnoblinCtx, _object: u64, _interface: GnoblinStr, _out: *mut u64) -> i32 {
    native_only("protocol_create")
}

// ---- events between plugins ------------------------------------------------------------------------------------------------------

unsafe extern "C" fn event_subscribe(
    ctx: GnoblinCtx,
    name: GnoblinStr,
    invoke: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    // SAFETY: the caller lends the name's bytes.
    let name = unsafe { raw::str_bytes(&name) };
    register(
        ctx,
        "event_subscribe",
        op::EVENT_SUBSCRIBE,
        Callback::Invoke(invoke),
        user,
        drop_user,
        |w| {
            w.bytes(&name);
        },
    )
}

unsafe extern "C" fn event_emit(ctx: GnoblinCtx, name: GnoblinStr, args: *const GnoblinValue, n_args: usize) -> i32 {
    guard(abi::E_PANIC, "event_emit", || {
        if let Err(code) = check_ctx(ctx, "event_emit") {
            return code;
        }
        // SAFETY: the caller lends the name and `n_args` values.
        let (name, values) = match unsafe { (raw::str_bytes(&name), values(args, n_args)) } {
            (name, Ok(values)) => (name, values),
            (_, Err(code)) => return code,
        };
        let mut w = Writer::new();
        w.bytes(&name).values(&values);
        client::call_rc(op::EVENT_EMIT, w).rc
    })
}

#[cfg(feature = "next-minor")]
unsafe extern "C" fn uptime_ms() -> u64 {
    guard(0, "uptime_ms", || {
        let reply = client::call_rc(op::UPTIME_MS, Writer::new());
        if reply.rc < 0 {
            return 0;
        }
        read_out(&reply, Reader::u64).unwrap_or(0)
    })
}
