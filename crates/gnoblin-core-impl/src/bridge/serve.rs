//! Each `Call` of a program, replayed against the real tables with the program's context.
//!
//! The arguments are read in the order the program's table writes them (`gnoblin-bridge-client`'s `table.rs` and `object.rs`): a
//! registration starts with the program's id for its callback, and an optional callback (an answer, an exit) ends with it, zero for
//! none. The out-parameters go back in the order that table reads them. A refusal is checked exactly as a native plugin's is, because
//! it is the same function with the same context.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::rc::Rc;

use gnoblin_bridge_client::raw::{self, Arena};
use gnoblin_bridge_client::wire::{
    CatalogEntry, Claim, Failure, Member, Message, NAMESPACES, Reader, Res, Spawn, Timing, Value, Writer, op,
};
use gnoblin_core_abi::{
    self as abi, GnoblinBuf, GnoblinCatalogEntry, GnoblinCtxInfo, GnoblinDropFn, GnoblinFailure, GnoblinImpl,
    GnoblinInit, GnoblinMember, GnoblinNodes, GnoblinObjectApi, GnoblinStats, GnoblinStr, GnoblinValue,
};
use gnoblin_plugin_host::handle::{KIND_PENDING, KIND_REG, decode};

use super::Gen;
use super::proxy::{self, Answers, HostClosures, Remote};
use crate::guard::{last_error, set_code_error, set_error};
use crate::table::API;

/// What a call answers: its code and its out-parameters, and the failure of an object table as data.
struct Done {
    rc: i32,
    out: Writer,
    failure: Failure,
    /// The text of the failure: the core's last error, or the library's for an object table.
    error: Option<String>,
}

impl Done {
    fn code(rc: i32) -> Done {
        Done {
            rc,
            out: Writer::new(),
            failure: Failure::default(),
            error: None,
        }
    }

    fn with(rc: i32, write: impl FnOnce(&mut Writer)) -> Done {
        let mut done = Done::code(rc);
        if rc >= 0 {
            write(&mut done.out);
        }
        done
    }
}

/// The code a function that returns a handle failed with: the symbol its last-error text starts with.
fn code_of_last_error() -> i32 {
    let text = last_error();
    let symbol = text.split(':').next().unwrap_or("");
    abi::types::CONSTS
        .iter()
        .find(|constant| constant.name.starts_with("E_") && constant.name == symbol)
        .and_then(|constant| i32::try_from(constant.value).ok())
        .unwrap_or(abi::E_ERR)
}

/// A registration's answer: the handle, or the code its last error names.
fn registered(reg: u64) -> Done {
    if reg == 0 {
        Done::code(code_of_last_error())
    } else {
        Done::with(abi::E_OK, |w| {
            w.u64(reg);
        })
    }
}

fn str_of(bytes: &[u8]) -> GnoblinStr {
    raw::str_of(bytes)
}

/// Values a program sent, as the table reads them, with the closures they carry as proxies.
struct Values {
    raws: Vec<GnoblinValue>,
    _arena: Arena,
    _values: Vec<Value>,
}

/// Turns `values` into raw values for one call; the closures among them become proxies in `closures`. `Err` is the code.
fn raws(values: Vec<Value>, closures: &HostClosures) -> Result<Values, i32> {
    let arena = Arena::new();
    let raws = raw::values_to_raw(&values, &arena, closures).map_err(|error| {
        set_code_error(abi::E_TYPE, error);
        abi::E_TYPE
    })?;
    Ok(Values {
        raws,
        _arena: arena,
        _values: values,
    })
}

/// A value the table wrote, copied for the wire. `Err` is the code.
///
/// # Safety
///
/// `value` is well-formed for the call.
unsafe fn copied(value: &GnoblinValue) -> Result<Value, i32> {
    // SAFETY: forwarded.
    unsafe { raw::value_from_raw(value, &HostClosures::none()) }.map_err(|error| {
        set_code_error(
            abi::E_TYPE,
            format!("the answer cannot cross to a program plugin: {error}"),
        );
        abi::E_TYPE
    })
}

/// A proxy for the callback `id` of a registering function, and the `user` the table gets.
fn proxy(program: &Gen, id: u64, answers: Answers) -> (Rc<Remote>, *mut c_void) {
    let remote = Remote::new(&program.link, program.ctx, id, answers);
    let user = Remote::user(&remote);
    (remote, user)
}

/// Registers through `register` with a proxy of `id` as `user`, and settles the proxy by the answer.
fn register(program: &Gen, id: u64, answers: Answers, register: impl FnOnce(*mut c_void) -> u64) -> Done {
    let (remote, user) = proxy(program, id, answers);
    let reg = register(user);
    Remote::settle(&remote, reg != 0);
    registered(reg)
}

/// An optional callback: none for id 0, else a proxy and its `user`.
fn optional(program: &Gen, id: u64) -> Option<(Rc<Remote>, *mut c_void)> {
    (id != 0).then(|| proxy(program, id, Answers::Never))
}

/// Settles an optional proxy by a call's code.
fn settle(remote: Option<(Rc<Remote>, *mut c_void)>, rc: i32) {
    if let Some((remote, _)) = remote {
        Remote::settle(&remote, rc >= 0);
    }
}

/// The `user` of an optional proxy, null for none.
fn user_of(remote: &Option<(Rc<Remote>, *mut c_void)>) -> *mut c_void {
    remote.as_ref().map_or(core::ptr::null_mut(), |(_, user)| *user)
}

const RELEASE: Option<GnoblinDropFn> = Some(proxy::release as GnoblinDropFn);

/// Releases a buffer the table handed out, after its bytes were copied.
fn take_buf(mut buf: GnoblinBuf) -> Vec<u8> {
    // SAFETY: `ptr` is the table's buffer of `len` bytes.
    let bytes = unsafe { raw::bytes_at(buf.ptr, buf.len) };
    // SAFETY: the buffer came from the table, which frees it once.
    unsafe { (API.buf_free)(&raw mut buf) };
    bytes
}

fn empty_buf() -> GnoblinBuf {
    GnoblinBuf {
        ptr: core::ptr::null_mut(),
        len: 0,
        cap: 0,
    }
}

fn empty_str() -> GnoblinStr {
    GnoblinStr {
        ptr: core::ptr::null(),
        len: 0,
    }
}

/// `remove` and `cancel` take only a handle the program was given: one its own generation owns. `Err` is the code.
fn owned(program: &Gen, kind: u64, handle: u64, what: &str) -> Result<(), i32> {
    let owner = decode(kind, handle).and_then(|id| crate::registry::HOST.owner_of(id));
    if owner == Some(program.generation) {
        Ok(())
    } else {
        set_code_error(
            abi::E_STALE,
            format!("{what}: {handle:#x} is not a handle of this plugin"),
        );
        Err(abi::E_STALE)
    }
}

/// Serves one call of `program`. `None` when the reply comes later (an export call that waits for another program).
///
/// # Errors
///
/// The arguments are not what the operation's layout says: a protocol error.
pub(super) fn call(program: &Gen, seq: u32, op: u16, args: &[u8]) -> Res<Option<Message>> {
    set_error(String::new());
    let mut r = Reader::new(args);
    let done = match op::split(op) {
        Some((namespace, field)) => match program.table(namespace) {
            Some(table) => object(program, table, namespace, field, &mut r)?,
            None => {
                // A program reaches an object table only after it opened its namespace; its arguments are not read.
                let name = NAMESPACES.get(usize::from(namespace)).copied().unwrap_or("?");
                set_code_error(abi::E_LOAD, format!("{name} was not opened for this plugin"));
                return Ok(Some(reply(seq, Done::code(abi::E_LOAD))));
            }
        },
        None => match core(program, seq, op, &mut r)? {
            Ok(done) => done,
            Err(message) => return Ok(message),
        },
    };
    r.end()?;
    Ok(Some(reply(seq, done)))
}

fn reply(seq: u32, done: Done) -> Message {
    let error = if done.rc < 0 {
        done.error.unwrap_or_else(last_error)
    } else {
        String::new()
    };
    Message::Reply {
        seq,
        rc: done.rc,
        out: done.out.finish(),
        error,
        failure: done.failure,
    }
}

/// An operation of the core table. `Err` for an export call, which answers in a message of its own, now or later (`None`).
fn core(program: &Gen, seq: u32, op: u16, r: &mut Reader<'_>) -> Res<Result<Done, Option<Message>>> {
    let ctx = program.ctx;
    // SAFETY (every call below): each is a function of the core's own table, called on the plugin host thread with the program's
    // context and with arguments that live until it returns: strings and values point into what this function read, out-parameters
    // are locals.
    let done = unsafe {
        match op {
            op::CTX_INFO => {
                let mut info = GnoblinCtxInfo {
                    size: size_of::<GnoblinCtxInfo>() as u32,
                    generation: 0,
                    reload_count: 0,
                    isolate: 0,
                    module_path: empty_str(),
                    state_dir: empty_str(),
                };
                let rc = (API.ctx_info)(ctx, &raw mut info);
                Done::with(rc, |w| {
                    w.u64(info.generation)
                        .u32(info.reload_count)
                        .u32(info.isolate)
                        .bytes(&raw::str_bytes(&info.module_path))
                        .bytes(&raw::str_bytes(&info.state_dir));
                })
            }
            op::CATALOG_CLASS => {
                let name = r.bytes()?;
                let class = (API.catalog_class)(ctx, name.as_ptr(), name.len());
                if class == 0 {
                    Done::code(code_of_last_error())
                } else {
                    Done::with(abi::E_OK, |w| {
                        w.u32(class);
                    })
                }
            }
            op::CATALOG_MEMBER => {
                let (class, kind, name) = (r.u32()?, r.u32()?, r.bytes()?);
                let mut member = GnoblinMember {
                    size: size_of::<GnoblinMember>() as u32,
                    id: 0,
                    kind: 0,
                    value_kind: 0,
                    flags: 0,
                    arg_count: 0,
                    arg_kinds: core::ptr::null(),
                    arg_names: empty_str(),
                };
                let rc = (API.catalog_member)(ctx, class, kind, name.as_ptr(), name.len(), &raw mut member);
                Done::with(rc, |w| raw::member_from_raw(&member).write(w))
            }
            op::CATALOG_EACH => {
                let (class, kind) = (r.u32()?, r.u32()?);
                let mut members: Vec<Member> = Vec::new();
                let rc = (API.catalog_each)(ctx, class, kind, collect_member, (&raw mut members).cast());
                Done::with(rc, |w| {
                    w.u32(u32::try_from(members.len()).unwrap_or(u32::MAX));
                    for member in &members {
                        member.write(w);
                    }
                })
            }
            op::ON_SHUTDOWN => {
                let id = r.u64()?;
                register(program, id, Answers::Never, |user| {
                    (API.on_shutdown)(ctx, proxy::shutdown, user, RELEASE)
                })
            }
            op::ON_SIGNAL => {
                let (id, node, class, signal) = (r.u64()?, r.u64()?, r.u32()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (API.on_signal)(ctx, node, class, signal, proxy::event, user, RELEASE)
                })
            }
            op::REMOVE => {
                let reg = r.u64()?;
                match owned(program, KIND_REG, reg, "remove") {
                    Ok(()) => Done::code((API.remove)(reg)),
                    Err(code) => Done::code(code),
                }
            }
            op::STATS => {
                let mut stats = GnoblinStats {
                    size: size_of::<GnoblinStats>() as u32,
                    reserved: 0,
                    registrations: 0,
                    callbacks: 0,
                    panics: 0,
                    retired_generations: 0,
                    stale_calls: 0,
                };
                let rc = (API.stats)(ctx, &raw mut stats);
                Done::with(rc, |w| {
                    w.u64(stats.registrations)
                        .u64(stats.callbacks)
                        .u64(stats.panics)
                        .u64(stats.retired_generations)
                        .u64(stats.stale_calls);
                })
            }
            op::TREE_ATTACH => Done::code((API.tree_attach)(ctx, r.u32()?)),
            op::TREE_ROOT => {
                let mut node = 0;
                let rc = (API.tree_root)(ctx, &raw mut node);
                Done::with(rc, |w| {
                    w.u64(node);
                })
            }
            op::NODE_EXISTS => Done::code((API.node_exists)(ctx, r.u64()?)),
            op::NODE_CLASS => {
                let class = (API.node_class)(ctx, r.u64()?);
                if class == 0 {
                    Done::code(code_of_last_error())
                } else {
                    Done::with(abi::E_OK, |w| {
                        w.u32(class);
                    })
                }
            }
            op::NODE_PARENT => {
                let mut parent = 0;
                let rc = (API.node_parent)(ctx, r.u64()?, &raw mut parent);
                Done::with(rc, |w| {
                    w.u64(parent);
                })
            }
            op::NODE_CHILDREN => {
                let mut list = nodes_out();
                let rc = (API.node_children)(ctx, r.u64()?, &raw mut list);
                nodes(rc, list)
            }
            op::CLASS_NODES => {
                let mut list = nodes_out();
                let rc = (API.class_nodes)(ctx, r.u32()?, &raw mut list);
                nodes(rc, list)
            }
            op::NODE_GET => {
                let (node, prop) = (r.u64()?, r.u32()?);
                let mut out = raw::none_value();
                let rc = (API.node_get)(ctx, node, prop, &raw mut out);
                let done = if rc < 0 {
                    Done::code(rc)
                } else {
                    match copied(&out) {
                        Ok(value) => Done::with(rc, |w| {
                            w.value(&value);
                        }),
                        Err(code) => Done::code(code),
                    }
                };
                if out.flags & abi::VALUE_OWNED != 0 {
                    (API.value_free)(&raw mut out);
                }
                done
            }
            op::CLASS_NAME => {
                let mut name = empty_str();
                let rc = (API.class_name)(ctx, r.u32()?, &raw mut name);
                Done::with(rc, |w| {
                    w.bytes(&raw::str_bytes(&name));
                })
            }
            op::WRITE_CREATE => {
                let mut node = 0;
                let rc = (API.write_create)(ctx, r.u32()?, &raw mut node);
                Done::with(rc, |w| {
                    w.u64(node);
                })
            }
            op::WRITE_DESTROY => Done::code((API.write_destroy)(ctx, r.u64()?)),
            op::WRITE_INSERT => Done::code((API.write_insert)(ctx, r.u64()?, r.u64()?, r.i64()?)),
            op::WRITE_SET => {
                let (node, prop, value, seconds) = (r.u64()?, r.u32()?, r.value()?, r.f64()?);
                with_values(program, vec![value], |raws| {
                    Done::code((API.write_set)(ctx, node, prop, raws.as_ptr(), seconds))
                })
            }
            op::WRITE_SET_TIMED => {
                let (node, prop, value, timing) = (r.u64()?, r.u32()?, r.value()?, Timing::read(r)?);
                let timing = raw::timing_to_raw(&timing);
                with_values(program, vec![value], |raws| {
                    Done::code((API.write_set_timed)(ctx, node, prop, raws.as_ptr(), &raw const timing))
                })
            }
            op::WRITE_CALL => {
                let (node, method, values, id) = (r.u64()?, r.u32()?, r.values()?, r.u64()?);
                with_values(program, values, |raws| {
                    pending(program, id, |cb, user, out| {
                        (API.write_call)(ctx, node, method, raws.as_ptr(), raws.len(), cb, user, RELEASE, out)
                    })
                })
            }
            op::FLUSH => {
                let id = r.u64()?;
                pending(program, id, |cb, user, out| (API.flush)(ctx, cb, user, RELEASE, out))
            }
            op::CALL => {
                let (object, class, method, values, id) = (r.u64()?, r.u32()?, r.u32()?, r.values()?, r.u64()?);
                with_values(program, values, |raws| {
                    pending(program, id, |cb, user, out| {
                        (API.call)(
                            ctx,
                            object,
                            class,
                            method,
                            raws.as_ptr(),
                            raws.len(),
                            cb,
                            user,
                            RELEASE,
                            out,
                        )
                    })
                })
            }
            op::CANCEL => {
                let handle = r.u64()?;
                match owned(program, KIND_PENDING, handle, "cancel") {
                    Ok(()) => Done::code((API.cancel)(handle)),
                    Err(code) => Done::code(code),
                }
            }
            op::ON_CHANGE => {
                let (id, node, class, prop) = (r.u64()?, r.u64()?, r.u32()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (API.on_change)(ctx, node, class, prop, proxy::node, user, RELEASE)
                })
            }
            op::ON_NODE_CREATED => {
                let (id, class) = (r.u64()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (API.on_node_created)(ctx, class, proxy::node, user, RELEASE)
                })
            }
            op::ON_NODE_DESTROYED => {
                let (id, class) = (r.u64()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (API.on_node_destroyed)(ctx, class, proxy::node, user, RELEASE)
                })
            }
            op::CLAIM => {
                let (id, seat, spec) = (r.u64()?, r.u64()?, Claim::read(r)?);
                let spec = raw::claim_to_raw(&spec);
                let callback = optional(program, id);
                let reg = (API.claim)(
                    ctx,
                    seat,
                    &raw const spec,
                    callback.as_ref().map(|_| proxy::claim as abi::GnoblinClaimFn),
                    user_of(&callback),
                    callback.as_ref().and(RELEASE),
                );
                settle(callback, if reg == 0 { abi::E_ERR } else { abi::E_OK });
                registered(reg)
            }
            op::TIMER_ADD => {
                let (id, ms, repeat) = (r.u64()?, r.u32()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (API.timer_add)(ctx, ms, repeat, proxy::timer, user, RELEASE)
                })
            }
            op::SPAWN => {
                let count = r.u32()?;
                let argv = (0..count).map(|_| r.bytes()).collect::<Res<Vec<Vec<u8>>>>()?;
                let options = match r.u8()? {
                    0 => None,
                    _ => Some(Spawn::read(r)?),
                };
                let id = r.u64()?;
                let arena = Arena::new();
                let strs: Vec<GnoblinStr> = argv.iter().map(|arg| str_of(arg)).collect();
                let options = options.as_ref().map(|options| raw::spawn_to_raw(options, &arena));
                let callback = optional(program, id);
                let mut process = 0;
                let rc = (API.spawn)(
                    ctx,
                    strs.as_ptr(),
                    strs.len(),
                    options.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
                    callback.as_ref().map(|_| proxy::exit as abi::GnoblinExitFn),
                    user_of(&callback),
                    callback.as_ref().and(RELEASE),
                    &raw mut process,
                );
                settle(callback, rc);
                Done::with(rc, |w| {
                    w.u64(process);
                })
            }
            op::PROC_KILL => {
                let (process, signal) = (r.u64()?, r.bytes()?);
                Done::code((API.proc_kill)(ctx, process, signal.as_ptr(), signal.len()))
            }
            op::STATE_PUT => {
                let (key, data, version) = (r.bytes()?, r.bytes()?, r.u32()?);
                Done::code((API.state_put)(
                    ctx,
                    key.as_ptr(),
                    key.len(),
                    data.as_ptr(),
                    data.len(),
                    version,
                ))
            }
            op::STATE_GET => {
                let key = r.bytes()?;
                let mut buf = empty_buf();
                let mut version = 0;
                let rc = (API.state_get)(ctx, key.as_ptr(), key.len(), &raw mut buf, &raw mut version);
                let data = take_buf(buf);
                Done::with(rc, |w| {
                    w.bytes(&data).u32(version);
                })
            }
            op::NODE_ADOPT => {
                let (class, name, flags) = (r.u32()?, r.bytes()?, r.u32()?);
                let mut node = 0;
                let rc = (API.node_adopt)(ctx, class, name.as_ptr(), name.len(), flags, &raw mut node);
                Done::with(rc, |w| {
                    w.u64(node);
                })
            }
            op::SETTING_SET => {
                let (key, value) = (r.bytes()?, r.value()?);
                with_values(program, vec![value], |raws| {
                    Done::code((API.setting_set)(ctx, key.as_ptr(), key.len(), raws.as_ptr()))
                })
            }
            op::REPORT_CONFIG => {
                let (revision, document) = (r.u64()?, r.bytes()?);
                Done::code((API.report_config)(ctx, revision, document.as_ptr(), document.len()))
            }
            op::REPORT_CONFIG_REJECTED => {
                let (revision, reason) = (r.u64()?, r.bytes()?);
                Done::code((API.report_config_rejected)(
                    ctx,
                    revision,
                    reason.as_ptr(),
                    reason.len(),
                ))
            }
            op::SUBSCRIBE => {
                let (id, class, signal) = (r.u64()?, r.u32()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (API.subscribe)(ctx, class, signal, proxy::event, user, RELEASE)
                })
            }
            op::OBJECT_API => Done::code(match program.open(r.u8()?) {
                Ok(_) => abi::E_OK,
                Err(code) => code,
            }),
            op::NODE_EFFECTS_SERIAL => {
                let mut serial = 0;
                let rc = (API.node_effects_serial)(ctx, r.u64()?, &raw mut serial);
                Done::with(rc, |w| {
                    w.u64(serial);
                })
            }
            op::TAKE_NOTICES => {
                let mut buf = empty_buf();
                let rc = (API.take_notices)(ctx, &raw mut buf);
                let data = take_buf(buf);
                Done::with(rc, |w| {
                    w.bytes(&data);
                })
            }
            op::NEXT_TIMER => {
                let mut ms = 0;
                let rc = (API.next_timer)(ctx, &raw mut ms);
                Done::with(rc, |w| {
                    w.u64(ms);
                })
            }
            op::OPERATION_BEGIN => {
                let mut operation = 0;
                let rc = (API.operation_begin)(ctx, &raw mut operation);
                Done::with(rc, |w| {
                    w.u64(operation);
                })
            }
            op::OPERATION_FINISH => {
                let (operation, code, words) = (r.u64()?, r.bytes()?, r.bytes()?);
                Done::code((API.operation_finish)(ctx, operation, str_of(&code), str_of(&words)))
            }
            op::EXPORT_REGISTER => {
                let (id, name) = (r.u64()?, r.bytes()?);
                match String::from_utf8(name) {
                    Ok(name) => register(program, id, Answers::Refused, |user| {
                        let ask = super::export_asker(program, id, &name);
                        crate::plugin_exports::register_remote(ctx, &name, ask, proxy::invoke, user, RELEASE)
                    }),
                    Err(_) => {
                        set_code_error(abi::E_ERR, "export_register: a name that is not UTF-8");
                        Done::code(abi::E_ERR)
                    }
                }
            }
            op::CONFIG_BLOCK => {
                let mut buf = empty_buf();
                let rc = (API.config_block)(ctx, &raw mut buf);
                let data = take_buf(buf);
                Done::with(rc, |w| {
                    w.bytes(&data);
                })
            }
            op::ON_CONFIG => {
                let id = r.u64()?;
                register(program, id, Answers::Never, |user| {
                    (API.on_config)(ctx, proxy::config, user, RELEASE)
                })
            }
            op::EXPORT_CALL => {
                let (name, values) = (r.bytes()?, r.values()?);
                return Ok(Err(super::export_call(program, seq, &name, values)));
            }
            op::EVENT_SUBSCRIBE => {
                let (id, name) = (r.u64()?, r.bytes()?);
                register(program, id, Answers::Never, |user| {
                    (API.event_subscribe)(ctx, str_of(&name), proxy::invoke, user, RELEASE)
                })
            }
            op::EVENT_EMIT => {
                let (name, values) = (r.bytes()?, r.values()?);
                with_values(program, values, |raws| {
                    Done::code((API.event_emit)(ctx, str_of(&name), raws.as_ptr(), raws.len()))
                })
            }
            #[cfg(feature = "next-minor")]
            op::UPTIME_MS => {
                let ms = (API.uptime_ms)();
                Done::with(abi::E_OK, |w| {
                    w.u64(ms);
                })
            }
            _ => {
                set_code_error(
                    abi::E_UNSUPPORTED,
                    format!("operation {op} is not one a program plugin can call"),
                );
                Done::code(abi::E_UNSUPPORTED)
            }
        }
    };
    Ok(Ok(done))
}

fn nodes_out() -> GnoblinNodes {
    GnoblinNodes {
        ptr: core::ptr::null(),
        len: 0,
    }
}

/// The answer of a call that lent a list of nodes: `list`, read now.
fn nodes(rc: i32, list: GnoblinNodes) -> Done {
    // SAFETY: the table lends `len` node ids at `ptr` until its next call.
    let ids = unsafe { raw::slice_at(list.ptr, list.len) };
    Done::with(rc, |w| {
        w.u64s(&ids);
    })
}

/// Runs `call` with `values` as raw values; the closures among them are proxies the table keeps when the call succeeds.
fn with_values(program: &Gen, values: Vec<Value>, call: impl FnOnce(&[GnoblinValue]) -> Done) -> Done {
    let closures = HostClosures::new(&program.link, program.ctx, Answers::Last);
    let values = match raws(values, &closures) {
        Ok(values) => values,
        Err(code) => return Done::code(code),
    };
    let done = call(&values.raws);
    closures.settle(done.rc >= 0);
    done
}

/// A call with an optional answer callback (`id`, zero for none) and a pending handle: `call` gets the callback, its `user` and
/// the out-parameter.
fn pending(
    program: &Gen,
    id: u64,
    call: impl FnOnce(Option<abi::GnoblinAnswerFn>, *mut c_void, *mut u64) -> i32,
) -> Done {
    let callback = optional(program, id);
    let mut handle = 0;
    let rc = call(
        callback.as_ref().map(|_| proxy::answer as abi::GnoblinAnswerFn),
        user_of(&callback),
        &raw mut handle,
    );
    settle(callback, rc);
    Done::with(rc, |w| {
        w.u64(handle);
    })
}

unsafe extern "C" fn collect_member(user: *mut c_void, member: *const GnoblinMember) -> i32 {
    // SAFETY: `user` is the `Vec<Member>` of `core`'s `CATALOG_EACH`, alive for the walk; the member is readable for the call.
    unsafe {
        if let (Some(members), Some(member)) = (user.cast::<Vec<Member>>().as_mut(), member.as_ref()) {
            members.push(raw::member_from_raw(member));
        }
    }
    0
}

unsafe extern "C" fn collect_entry(user: *mut c_void, entry: *const GnoblinCatalogEntry) -> i32 {
    // SAFETY: as for `collect_member`, with a `Vec<CatalogEntry>`.
    unsafe {
        if let (Some(entries), Some(entry)) = (user.cast::<Vec<CatalogEntry>>().as_mut(), entry.as_ref()) {
            entries.push(raw::catalog_entry_from_raw(entry));
        }
    }
    0
}

/// The failure an object table recorded for its last call on this thread, as data.
fn failure_of(table: &GnoblinObjectApi) -> Failure {
    let end = core::mem::offset_of!(GnoblinObjectApi, last_failure) + size_of::<usize>();
    if !abi::table_has(table.size, end) {
        return Failure::default();
    }
    let mut out = GnoblinFailure {
        size: size_of::<GnoblinFailure>() as u32,
        kind: 0,
        code: 0,
        reserved: 0,
        reason: empty_str(),
        target: empty_str(),
        words: empty_str(),
    };
    // SAFETY: the table's own function with a writable struct whose size is set; the text it lends is copied at once.
    unsafe {
        if (table.last_failure)(&raw mut out) != abi::E_OK {
            return Failure::default();
        }
        Failure {
            kind: out.kind,
            code: out.code,
            reason: String::from_utf8_lossy(&raw::str_bytes(&out.reason)).into_owned(),
            target: String::from_utf8_lossy(&raw::str_bytes(&out.target)).into_owned(),
            words: String::from_utf8_lossy(&raw::str_bytes(&out.words)).into_owned(),
        }
    }
}

/// Reads `n` property inits as the program's object table writes them: a count, then each member and its value.
fn inits(r: &mut Reader<'_>) -> Res<(Vec<u32>, Vec<Value>)> {
    let count = r.u32()?;
    let mut members = Vec::new();
    let mut values = Vec::new();
    for _ in 0..count {
        members.push(r.u32()?);
        values.push(r.value()?);
    }
    Ok((members, values))
}

/// The raw inits of `members` and their raw values.
fn raw_inits(members: &[u32], raws: &[GnoblinValue]) -> Vec<GnoblinInit> {
    members
        .iter()
        .zip(raws)
        .map(|(member, value)| GnoblinInit {
            member: *member,
            reserved: 0,
            value: *value,
        })
        .collect()
}

/// A value an object call lent through `out`, copied.
fn lent_value(rc: i32, out: &GnoblinValue) -> Done {
    if rc < 0 {
        return Done::code(rc);
    }
    // SAFETY: the table lent a well-formed value until its next call; it is copied now.
    match unsafe { copied(out) } {
        Ok(value) => Done::with(rc, |w| {
            w.value(&value);
        }),
        Err(code) => Done::code(code),
    }
}

/// An operation of namespace `namespace`'s object table, `table`.
fn object(program: &Gen, table: &GnoblinObjectApi, namespace: u8, field: u16, r: &mut Reader<'_>) -> Res<Done> {
    let ctx = program.ctx;
    // SAFETY (every call below): the library's own table, as for `core`.
    let mut done = unsafe {
        match field {
            op::CLASS_ID => {
                let name = r.bytes()?;
                let mut class = 0;
                let rc = (table.class_id)(ctx, str_of(&name), &raw mut class);
                Done::with(rc, |w| {
                    w.u32(class);
                })
            }
            op::MEMBER_ID => {
                let (class, kind, name) = (r.u32()?, r.u32()?, r.bytes()?);
                let mut member = 0;
                let rc = (table.member_id)(ctx, class, kind, str_of(&name), &raw mut member);
                Done::with(rc, |w| {
                    w.u32(member);
                })
            }
            op::OBJ_CATALOG_EACH => {
                let mut entries: Vec<CatalogEntry> = Vec::new();
                let rc = (table.catalog_each)(ctx, collect_entry, (&raw mut entries).cast());
                Done::with(rc, |w| {
                    w.u32(u32::try_from(entries.len()).unwrap_or(u32::MAX));
                    for entry in &entries {
                        entry.write(w);
                    }
                })
            }
            op::CREATE => {
                let class = r.u32()?;
                let (members, values) = inits(r)?;
                with_values(program, values, |raws| {
                    let inits = raw_inits(&members, raws);
                    let mut obj = 0;
                    let rc = (table.create)(ctx, class, inits.as_ptr(), inits.len(), &raw mut obj);
                    Done::with(rc, |w| {
                        w.u64(obj);
                    })
                })
            }
            op::DESTROY => Done::code((table.destroy)(ctx, r.u64()?)),
            op::RELEASE => Done::code((table.release)(ctx, r.u64()?)),
            op::RETAIN => Done::code((table.retain)(ctx, r.u64()?)),
            op::GET => {
                let (obj, member) = (r.u64()?, r.u32()?);
                let mut out = raw::none_value();
                let rc = (table.get)(ctx, obj, member, &raw mut out);
                lent_value(rc, &out)
            }
            op::SET => {
                let (obj, member, value) = (r.u64()?, r.u32()?, r.value()?);
                with_values(program, vec![value], |raws| {
                    Done::code((table.set)(ctx, obj, member, raws.as_ptr()))
                })
            }
            op::UPDATE => {
                let obj = r.u64()?;
                let (members, values) = inits(r)?;
                with_values(program, values, |raws| {
                    let inits = raw_inits(&members, raws);
                    Done::code((table.update)(ctx, obj, inits.as_ptr(), inits.len()))
                })
            }
            op::SET_TIMED => {
                let (obj, member, value, timing) = (r.u64()?, r.u32()?, r.value()?, Timing::read(r)?);
                let timing = raw::timing_to_raw(&timing);
                with_values(program, vec![value], |raws| {
                    Done::code((table.set_timed)(ctx, obj, member, raws.as_ptr(), &raw const timing))
                })
            }
            op::OBJ_CALL => {
                let (obj, member, values) = (r.u64()?, r.u32()?, r.values()?);
                with_values(program, values, |raws| {
                    let mut out = raw::none_value();
                    let rc = (table.call)(ctx, obj, member, raws.as_ptr(), raws.len(), &raw mut out);
                    lent_value(rc, &out)
                })
            }
            op::CALL_STATIC => {
                let (class, member, values) = (r.u32()?, r.u32()?, r.values()?);
                with_values(program, values, |raws| {
                    let mut out = raw::none_value();
                    let rc = (table.call_static)(ctx, class, member, raws.as_ptr(), raws.len(), &raw mut out);
                    lent_value(rc, &out)
                })
            }
            op::LISTEN => {
                let (id, obj, member) = (r.u64()?, r.u64()?, r.u32()?);
                register(program, id, Answers::Never, |user| {
                    (table.listen)(ctx, obj, member, proxy::invoke, user, RELEASE)
                })
            }
            op::UNLISTEN => Done::code((table.unlisten)(ctx, r.u64()?)),
            op::IMPLEMENT => {
                let (id, class, words) = (r.u64()?, r.u32()?, r.u64s()?);
                let (remote, user) = proxy(program, id, Answers::Last);
                let imp = GnoblinImpl {
                    size: size_of::<GnoblinImpl>() as u32,
                    reserved: 0,
                    implemented: words.as_ptr(),
                    n_words: words.len(),
                    invoke: Some(proxy::invoke),
                    user,
                    drop_user: RELEASE,
                };
                let mut obj = 0;
                let rc = (table.implement)(ctx, class, &raw const imp, &raw mut obj);
                Remote::settle(&remote, rc >= 0);
                Done::with(rc, |w| {
                    w.u64(obj);
                })
            }
            op::CLASS_OF => {
                let mut class = 0;
                let rc = (table.class_of)(ctx, r.u64()?, &raw mut class);
                Done::with(rc, |w| {
                    w.u32(class);
                })
            }
            _ => {
                set_code_error(
                    abi::E_UNSUPPORTED,
                    format!("object operation {field} is not one a program plugin can call"),
                );
                Done::code(abi::E_UNSUPPORTED)
            }
        }
    };
    if done.rc < 0 && done.failure.kind == 0 {
        done.failure = failure_of(table);
        done.error = Some(program.object_error(namespace, &done.failure));
    }
    Ok(done)
}

/// Keeps the proxies of a closure value a program sent for an export call: none can run there, so none is made.
pub(super) fn plain_values(values: &[Value]) -> Result<Vec<gnoblin_object::Val>, String> {
    let arena = Arena::new();
    let closures = HostClosures::none();
    let raws = raw::values_to_raw(values, &arena, &closures)?;
    raws.iter()
        // SAFETY: each raw value points into `values` and `arena`, alive for the read.
        .map(|value| unsafe { gnoblin_object::wire::from_raw(value, false) }.map_err(|fail| fail.full_text()))
        .collect()
}

/// The wire form of `value`, for an export's arguments.
pub(super) fn wire_value(value: &gnoblin_object::Val) -> Result<Value, String> {
    let arena = gnoblin_object::wire::Arena::new();
    let raw = gnoblin_object::wire::to_raw(value, &arena);
    // SAFETY: `raw` points into `value` and `arena`, alive for the read.
    let copied = unsafe { raw::value_from_raw(&raw, &HostClosures::none()) };
    arena.finish(false);
    copied
}
