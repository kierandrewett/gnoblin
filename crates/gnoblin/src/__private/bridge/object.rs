//! The program's object tables (`GnoblinObjectApi`), one per namespace of [`wire::NAMESPACES`](crate::bridge::wire::NAMESPACES). Each
//! function is generic over the namespace's index, so the three tables are the same code and a call names its namespace on the wire.
//!
//! A value an object call answers is lent until the next lend on the thread, as in process. `last_error_code` and `last_failure`
//! answer from the reply of the call that failed. `track` is refused: a tracker runs inside every read of the host's libraries, which
//! the host cannot wait on a program for.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::HashMap;

use crate::abi::{
    self as abi, GnoblinCatalogEntry, GnoblinCatalogFn, GnoblinClassId, GnoblinCtx, GnoblinDropFn, GnoblinFailure,
    GnoblinImpl, GnoblinInit, GnoblinInvokeFn, GnoblinMemberId, GnoblinObj, GnoblinObjectApi, GnoblinReg, GnoblinStr,
    GnoblinTiming, GnoblinTrackFn, GnoblinValue,
};

use crate::bridge::client::{self, Callback, Local, Reply, refuse};
use crate::bridge::raw::{self};
use crate::bridge::table::{check_ctx, guard, lend, put, register, values, write_sized};
use crate::bridge::wire::{CatalogEntry, Reader, Writer, op};

/// The object table of namespace `namespace`, with the catalog hash the host sent for it.
pub(crate) fn table(namespace: u8, hashes: [u64; 3]) -> GnoblinObjectApi {
    match namespace {
        0 => of::<0>(hashes[0]),
        1 => of::<1>(hashes[1]),
        _ => of::<2>(hashes[2]),
    }
}

fn of<const NS: u8>(catalog_hash: u64) -> GnoblinObjectApi {
    GnoblinObjectApi {
        size: size_of::<GnoblinObjectApi>() as u32,
        reserved: 0,
        catalog_hash,
        class_id: class_id::<NS>,
        member_id: member_id::<NS>,
        catalog_each: catalog_each::<NS>,
        create: create::<NS>,
        destroy: destroy::<NS>,
        release: release::<NS>,
        get: get::<NS>,
        set: set::<NS>,
        update: update::<NS>,
        set_timed: set_timed::<NS>,
        call: call::<NS>,
        call_static: call_static::<NS>,
        listen: listen::<NS>,
        unlisten: unlisten::<NS>,
        implement: implement::<NS>,
        class_of: class_of::<NS>,
        track,
        last_error_code,
        retain: retain::<NS>,
        last_failure,
    }
}

/// Runs object operation `field` of namespace `NS` with what `args` writes.
fn object_call<const NS: u8>(
    ctx: GnoblinCtx,
    what: &str,
    field: u16,
    args: impl FnOnce(&mut Writer) -> Result<(), i32>,
) -> Result<Reply, i32> {
    check_ctx(ctx, what)?;
    let mut w = Writer::new();
    args(&mut w)?;
    let reply = client::call_rc(op::object(NS, field), w);
    if reply.rc < 0 { Err(reply.rc) } else { Ok(reply) }
}

/// Reads an out-parameter of a reply.
fn read<'a, T>(reply: &'a Reply, read: impl FnOnce(&mut Reader<'a>) -> crate::bridge::wire::Res<T>) -> Result<T, i32> {
    read(&mut reply.reader())
        .map_err(|error| refuse(abi::E_ERR, format!("the compositor's reply is malformed: {error}")))
}

/// The code of an outcome: the reply's on success, the failure's otherwise.
fn code(outcome: Result<i32, i32>) -> i32 {
    outcome.unwrap_or_else(|code| code)
}

/// What the catalog described, kept for the life of the process as the catalog's own storage is.
type Entries = HashMap<(u8, u32, u32, u32), (Box<[u32]>, Box<[u8]>, Box<[u8]>)>;

thread_local! {
    static ENTRIES: RefCell<Entries> = RefCell::new(HashMap::new());
    /// The text `last_failure` lends.
    static FAILURE_TEXT: RefCell<(String, String, String)> = RefCell::new(Default::default());
}

unsafe extern "C" fn class_id<const NS: u8>(ctx: GnoblinCtx, name: GnoblinStr, out: *mut GnoblinClassId) -> i32 {
    guard(abi::E_PANIC, "class_id", || {
        code(
            object_call::<NS>(ctx, "class_id", op::CLASS_ID, |w| {
                // SAFETY: the caller lends the name's bytes.
                w.bytes(&unsafe { raw::str_bytes(&name) });
                Ok(())
            })
            .and_then(|reply| {
                let class = read(&reply, Reader::u32)?;
                // SAFETY: the caller passes a writable id.
                Ok(unsafe { put(out, class) })
            }),
        )
    })
}

unsafe extern "C" fn member_id<const NS: u8>(
    ctx: GnoblinCtx,
    class: GnoblinClassId,
    kind: u32,
    name: GnoblinStr,
    out: *mut GnoblinMemberId,
) -> i32 {
    guard(abi::E_PANIC, "member_id", || {
        code(
            object_call::<NS>(ctx, "member_id", op::MEMBER_ID, |w| {
                // SAFETY: the caller lends the name's bytes.
                w.u32(class).u32(kind).bytes(&unsafe { raw::str_bytes(&name) });
                Ok(())
            })
            .and_then(|reply| {
                let member = read(&reply, Reader::u32)?;
                // SAFETY: the caller passes a writable id.
                Ok(unsafe { put(out, member) })
            }),
        )
    })
}

unsafe extern "C" fn catalog_each<const NS: u8>(ctx: GnoblinCtx, cb: GnoblinCatalogFn, user: *mut c_void) -> i32 {
    guard(abi::E_PANIC, "catalog_each", || {
        let reply = match object_call::<NS>(ctx, "catalog_each", op::OBJ_CATALOG_EACH, |_| Ok(())) {
            Ok(reply) => reply,
            Err(code) => return code,
        };
        let entries = read(&reply, |r| {
            let count = r.u32()?;
            (0..count)
                .map(|_| CatalogEntry::read(r))
                .collect::<crate::bridge::wire::Res<Vec<_>>>()
        });
        let Ok(entries) = entries else {
            return abi::E_ERR;
        };
        for entry in entries {
            let raw = ENTRIES.with(|kept| {
                let mut kept = kept.borrow_mut();
                let (kinds, names, name) =
                    kept.entry((NS, entry.class, entry.member, entry.entry))
                        .or_insert_with(|| {
                            (
                                entry.arg_kinds.clone().into_boxed_slice(),
                                entry.arg_names.clone().into_boxed_slice(),
                                entry.name.clone().into_boxed_slice(),
                            )
                        });
                GnoblinCatalogEntry {
                    arg_count: u32::try_from(kinds.len()).unwrap_or(u32::MAX),
                    arg_kinds: kinds.as_ptr(),
                    arg_names: raw::str_of(names),
                    name: raw::str_of(name),
                    ..raw::catalog_entry_to_raw(&entry)
                }
            });
            // SAFETY: the plugin's walk function with its `user` and an entry whose storage lives for the process.
            let stop = unsafe { cb(user, &raw const raw) };
            if stop != 0 {
                return stop;
            }
        }
        abi::E_OK
    })
}

/// Writes `n` property inits: each member and its value.
///
/// # Safety
///
/// `inits` is null (with `n` zero) or `n` readable inits.
unsafe fn write_inits(w: &mut Writer, inits: *const GnoblinInit, n: usize) -> Result<(), i32> {
    // SAFETY: forwarded.
    let inits = unsafe { raw::slice_at(inits, n) };
    w.u32(u32::try_from(inits.len()).unwrap_or(u32::MAX));
    for init in &inits {
        // SAFETY: each init's value is well-formed, by the caller's guarantee.
        let value = unsafe { values(&raw const init.value, 1) }?;
        w.u32(init.member).value(&value[0]);
    }
    Ok(())
}

unsafe extern "C" fn create<const NS: u8>(
    ctx: GnoblinCtx,
    class: GnoblinClassId,
    inits: *const GnoblinInit,
    n: usize,
    out: *mut GnoblinObj,
) -> i32 {
    guard(abi::E_PANIC, "create", || {
        code(
            object_call::<NS>(ctx, "create", op::CREATE, |w| {
                w.u32(class);
                // SAFETY: the caller lends `n` inits.
                unsafe { write_inits(w, inits, n) }
            })
            .and_then(|reply| {
                let obj = read(&reply, Reader::u64)?;
                // SAFETY: the caller passes a writable handle.
                Ok(unsafe { put(out, obj) })
            }),
        )
    })
}

/// An operation that names one object and answers a code.
fn on_object<const NS: u8>(ctx: GnoblinCtx, what: &str, field: u16, obj: GnoblinObj) -> i32 {
    guard(abi::E_PANIC, what, || {
        code(
            object_call::<NS>(ctx, what, field, |w| {
                w.u64(obj);
                Ok(())
            })
            .map(|reply| reply.rc),
        )
    })
}

unsafe extern "C" fn destroy<const NS: u8>(ctx: GnoblinCtx, obj: GnoblinObj) -> i32 {
    on_object::<NS>(ctx, "destroy", op::DESTROY, obj)
}

unsafe extern "C" fn release<const NS: u8>(ctx: GnoblinCtx, obj: GnoblinObj) -> i32 {
    on_object::<NS>(ctx, "release", op::RELEASE, obj)
}

unsafe extern "C" fn retain<const NS: u8>(ctx: GnoblinCtx, obj: GnoblinObj) -> i32 {
    on_object::<NS>(ctx, "retain", op::RETAIN, obj)
}

/// Lends the value a reply answers through `out`.
///
/// # Safety
///
/// `out` is null or a writable value.
unsafe fn lend_out(reply: &Reply, out: *mut GnoblinValue) -> Result<i32, i32> {
    let value = read(reply, Reader::value)?;
    // SAFETY: forwarded.
    let out = unsafe { out.as_mut() }.ok_or_else(|| refuse(abi::E_ERR, "a null output pointer"))?;
    lend(value, out);
    Ok(reply.rc)
}

unsafe extern "C" fn get<const NS: u8>(
    ctx: GnoblinCtx,
    obj: GnoblinObj,
    member: GnoblinMemberId,
    out: *mut GnoblinValue,
) -> i32 {
    guard(abi::E_PANIC, "get", || {
        code(
            object_call::<NS>(ctx, "get", op::GET, |w| {
                w.u64(obj).u32(member);
                Ok(())
            })
            // SAFETY: the caller passes a writable value.
            .and_then(|reply| unsafe { lend_out(&reply, out) }),
        )
    })
}

unsafe extern "C" fn set<const NS: u8>(
    ctx: GnoblinCtx,
    obj: GnoblinObj,
    member: GnoblinMemberId,
    value: *const GnoblinValue,
) -> i32 {
    guard(abi::E_PANIC, "set", || {
        code(
            object_call::<NS>(ctx, "set", op::SET, |w| {
                // SAFETY: the caller lends a well-formed value.
                let value = unsafe { values(value, 1) }?;
                w.u64(obj).u32(member).value(&value[0]);
                Ok(())
            })
            .map(|reply| reply.rc),
        )
    })
}

unsafe extern "C" fn update<const NS: u8>(
    ctx: GnoblinCtx,
    obj: GnoblinObj,
    inits: *const GnoblinInit,
    n: usize,
) -> i32 {
    guard(abi::E_PANIC, "update", || {
        code(
            object_call::<NS>(ctx, "update", op::UPDATE, |w| {
                w.u64(obj);
                // SAFETY: the caller lends `n` inits.
                unsafe { write_inits(w, inits, n) }
            })
            .map(|reply| reply.rc),
        )
    })
}

unsafe extern "C" fn set_timed<const NS: u8>(
    ctx: GnoblinCtx,
    obj: GnoblinObj,
    member: GnoblinMemberId,
    value: *const GnoblinValue,
    timing: *const GnoblinTiming,
) -> i32 {
    guard(abi::E_PANIC, "set_timed", || {
        code(
            object_call::<NS>(ctx, "set_timed", op::SET_TIMED, |w| {
                // SAFETY: the caller lends a well-formed value and a readable timing.
                let (value, timing) = unsafe { (values(value, 1)?, timing.as_ref()) };
                let timing = timing.ok_or_else(|| refuse(abi::E_ERR, "set_timed: a null timing"))?;
                w.u64(obj).u32(member).value(&value[0]);
                // SAFETY: as above.
                unsafe { raw::timing_from_raw(timing) }.write(w);
                Ok(())
            })
            .map(|reply| reply.rc),
        )
    })
}

unsafe extern "C" fn call<const NS: u8>(
    ctx: GnoblinCtx,
    obj: GnoblinObj,
    member: GnoblinMemberId,
    args: *const GnoblinValue,
    n: usize,
    out: *mut GnoblinValue,
) -> i32 {
    guard(abi::E_PANIC, "call", || {
        code(
            object_call::<NS>(ctx, "call", op::OBJ_CALL, |w| {
                // SAFETY: the caller lends `n` values.
                let args = unsafe { values(args, n) }?;
                w.u64(obj).u32(member).values(&args);
                Ok(())
            })
            // SAFETY: the caller passes a writable value.
            .and_then(|reply| unsafe { lend_out(&reply, out) }),
        )
    })
}

unsafe extern "C" fn call_static<const NS: u8>(
    ctx: GnoblinCtx,
    class: GnoblinClassId,
    member: GnoblinMemberId,
    args: *const GnoblinValue,
    n: usize,
    out: *mut GnoblinValue,
) -> i32 {
    guard(abi::E_PANIC, "call_static", || {
        code(
            object_call::<NS>(ctx, "call_static", op::CALL_STATIC, |w| {
                // SAFETY: the caller lends `n` values.
                let args = unsafe { values(args, n) }?;
                w.u32(class).u32(member).values(&args);
                Ok(())
            })
            // SAFETY: the caller passes a writable value.
            .and_then(|reply| unsafe { lend_out(&reply, out) }),
        )
    })
}

unsafe extern "C" fn listen<const NS: u8>(
    ctx: GnoblinCtx,
    obj: GnoblinObj,
    member: GnoblinMemberId,
    cb: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register(
        ctx,
        "listen",
        op::object(NS, op::LISTEN),
        Callback::Invoke(cb),
        user,
        drop_user,
        |w| {
            w.u64(obj).u32(member);
        },
    )
}

unsafe extern "C" fn unlisten<const NS: u8>(ctx: GnoblinCtx, reg: GnoblinReg) -> i32 {
    on_object::<NS>(ctx, "unlisten", op::UNLISTEN, reg)
}

unsafe extern "C" fn implement<const NS: u8>(
    ctx: GnoblinCtx,
    class: GnoblinClassId,
    imp: *const GnoblinImpl,
    out: *mut GnoblinObj,
) -> i32 {
    guard(abi::E_PANIC, "implement", || {
        // SAFETY: the caller lends a readable implementation.
        let Some(imp) = (unsafe { imp.as_ref() }) else {
            return refuse(abi::E_ERR, "implement: a null implementation");
        };
        let Some(invoke) = imp.invoke else {
            return refuse(abi::E_TYPE, "implement: an implementation with no function");
        };
        // SAFETY: the bit mask is `n_words` readable words.
        let words = unsafe { raw::slice_at(imp.implemented, imp.n_words) };
        code(
            object_call::<NS>(ctx, "implement", op::IMPLEMENT, |w| {
                let id = client::hand_over(Local {
                    callback: Callback::Invoke(invoke),
                    user: imp.user as usize,
                    drop_user: imp.drop_user,
                });
                w.u64(id).u32(class).u64s(&words);
                Ok(())
            })
            .and_then(|reply| {
                let obj = read(&reply, Reader::u64)?;
                // SAFETY: the caller passes a writable handle.
                Ok(unsafe { put(out, obj) })
            }),
        )
    })
}

unsafe extern "C" fn class_of<const NS: u8>(ctx: GnoblinCtx, obj: GnoblinObj, out: *mut GnoblinClassId) -> i32 {
    guard(abi::E_PANIC, "class_of", || {
        code(
            object_call::<NS>(ctx, "class_of", op::CLASS_OF, |w| {
                w.u64(obj);
                Ok(())
            })
            .and_then(|reply| {
                let class = read(&reply, Reader::u32)?;
                // SAFETY: the caller passes a writable id.
                Ok(unsafe { put(out, class) })
            }),
        )
    })
}

unsafe extern "C" fn track(_ctx: GnoblinCtx, cb: Option<GnoblinTrackFn>, _user: *mut c_void) -> i32 {
    // Clearing a tracker never fails.
    if cb.is_none() {
        return abi::E_OK;
    }
    refuse(
        abi::E_UNSUPPORTED,
        "track runs inside every read of the compositor's libraries, and a program plugin runs in its own process: use a native plugin",
    )
}

unsafe extern "C" fn last_error_code(buf: *mut u8, cap: usize) -> usize {
    let reason = client::last_failure().reason;
    if !buf.is_null() && cap > 0 {
        let len = reason.len().min(cap - 1);
        // SAFETY: the caller passes `cap` writable bytes; `len + 1` of them are written.
        unsafe {
            core::ptr::copy_nonoverlapping(reason.as_ptr(), buf, len);
            *buf.add(len) = 0;
        }
    }
    reason.len()
}

unsafe extern "C" fn last_failure(out: *mut GnoblinFailure) -> i32 {
    let failure = client::last_failure();
    if out.is_null() {
        return abi::E_TYPE;
    }
    // SAFETY: `out` is writable and starts with its size, by the caller's guarantee.
    if (unsafe { *out.cast::<u32>() } as usize) < 2 * size_of::<u32>() {
        return abi::E_TYPE;
    }
    let raw = FAILURE_TEXT.with(|text| {
        let mut text = text.borrow_mut();
        *text = (failure.reason, failure.target, failure.words);
        GnoblinFailure {
            size: size_of::<GnoblinFailure>() as u32,
            kind: failure.kind,
            code: failure.code,
            reserved: 0,
            reason: raw::str_of(text.0.as_bytes()),
            target: raw::str_of(text.1.as_bytes()),
            words: raw::str_of(text.2.as_bytes()),
        }
    });
    // SAFETY: as above.
    unsafe { write_sized(out, raw) }
}
