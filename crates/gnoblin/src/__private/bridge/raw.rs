//! The C ABI's structs to the wire's plain forms and back, for both ends of the bridge.
//!
//! Reading a raw struct copies everything it points at, so what it gives owns its data. Building one points into the plain form and
//! into an [`Arena`] (the arrays it needs), so the caller keeps both alive while the raw struct is read: the rule `gnoblin_object::wire`
//! has for `Val`. A closure is the one thing that does not copy: each end says through [`Closures`] what it crosses as.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::RefCell;

use crate::abi::{
    self as abi, GnoblinAnswer, GnoblinCatalogEntry, GnoblinClaim, GnoblinClaimEvent, GnoblinClosure, GnoblinDropFn,
    GnoblinEffect, GnoblinEffectPass, GnoblinEvent, GnoblinInvokeFn, GnoblinMember, GnoblinNodeEvent,
    GnoblinProcessExit, GnoblinSpawn, GnoblinStr, GnoblinTiming, GnoblinValue,
};

use crate::bridge::wire::{
    Answer, CatalogEntry, Claim, ClaimEvent, Effect, Event, Member, NodeEvent, Pass, ProcessExit, Spawn, Timing, Value,
};

/// A closure of the C ABI, as its three parts.
pub type RawClosure = (GnoblinInvokeFn, *mut c_void, Option<GnoblinDropFn>);

/// What a closure crosses as, in each direction: each end of the bridge has its own table of them.
pub trait Closures {
    /// A closure leaving this end inside a value: the id it crosses as.
    ///
    /// # Errors
    ///
    /// The closure cannot cross (it has no function, or the far end could not run it).
    fn outgoing(&self, closure: &GnoblinClosure) -> Result<u64, String>;

    /// A closure id arriving inside a value: the closure that stands for it on this end.
    ///
    /// # Errors
    ///
    /// The id names nothing this end can stand in for.
    fn incoming(&self, id: u64) -> Result<RawClosure, String>;
}

/// The arrays a raw value built by [`value_to_raw`] points at, kept until the call that reads it is over.
#[derive(Default)]
pub struct Arena {
    // Boxed slices do not move when the vectors grow, so the pointers stay valid.
    values: RefCell<Vec<Box<[GnoblinValue]>>>,
    strs: RefCell<Vec<Box<[GnoblinStr]>>>,
    effects: RefCell<Vec<Box<[GnoblinEffect]>>>,
    passes: RefCell<Vec<Box<[GnoblinEffectPass]>>>,
    #[allow(clippy::vec_box)]
    closures: RefCell<Vec<Box<GnoblinClosure>>>,
}

impl Arena {
    /// An empty arena.
    pub fn new() -> Arena {
        Arena::default()
    }

    fn values(&self, values: Vec<GnoblinValue>) -> *const GnoblinValue {
        let boxed = values.into_boxed_slice();
        let ptr = boxed.as_ptr();
        self.values.borrow_mut().push(boxed);
        ptr
    }

    /// Keeps `strs` and gives their address.
    pub fn strs(&self, strs: Vec<GnoblinStr>) -> *const GnoblinStr {
        let boxed = strs.into_boxed_slice();
        let ptr = boxed.as_ptr();
        self.strs.borrow_mut().push(boxed);
        ptr
    }
}

/// A string borrowing `bytes`.
pub fn str_of(bytes: &[u8]) -> GnoblinStr {
    GnoblinStr {
        ptr: bytes.as_ptr(),
        len: bytes.len(),
    }
}

/// The `len` bytes at `ptr`, copied; empty for a null pointer.
///
/// # Safety
///
/// `ptr` is null or points at `len` readable bytes.
pub unsafe fn bytes_at(ptr: *const u8, len: usize) -> Vec<u8> {
    if ptr.is_null() || len == 0 {
        return Vec::new();
    }
    // SAFETY: the caller guarantees `len` readable bytes at `ptr`.
    unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec()
}

/// The bytes of a string, copied.
///
/// # Safety
///
/// The string is readable for its length.
pub unsafe fn str_bytes(text: &GnoblinStr) -> Vec<u8> {
    // SAFETY: forwarded.
    unsafe { bytes_at(text.ptr, text.len) }
}

/// The `n` items at `ptr`, copied; empty for a null pointer.
///
/// # Safety
///
/// `ptr` is null or points at `n` readable items.
pub unsafe fn slice_at<T: Copy>(ptr: *const T, n: usize) -> Vec<T> {
    if ptr.is_null() || n == 0 {
        return Vec::new();
    }
    // SAFETY: the caller guarantees `n` readable items at `ptr`.
    unsafe { std::slice::from_raw_parts(ptr, n) }.to_vec()
}

fn raw(kind: u32, bits: u64, ptr: *const c_void, len: usize) -> GnoblinValue {
    GnoblinValue {
        size: size_of::<GnoblinValue>() as u32,
        kind,
        flags: 0,
        reserved: 0,
        bits,
        ptr,
        len,
    }
}

/// A value that is none.
pub fn none_value() -> GnoblinValue {
    raw(abi::VALUE_NONE, 0, core::ptr::null(), 0)
}

/// The value a raw value holds, copied. A closure in it crosses as `closures` says.
///
/// # Safety
///
/// `value` is a well-formed `GnoblinValue`: its pointers readable for their lengths, its arrays and closures alive for the call.
pub unsafe fn value_from_raw(value: &GnoblinValue, closures: &dyn Closures) -> Result<Value, String> {
    // SAFETY: every pointer read below is the value's own, readable by the caller's guarantee.
    unsafe {
        Ok(match value.kind {
            0 | abi::VALUE_NONE => Value::None,
            abi::VALUE_BOOL => Value::Bool(value.bits != 0),
            abi::VALUE_INT => Value::Int(value.bits as i64),
            abi::VALUE_UINT => Value::Uint(value.bits),
            abi::VALUE_DOUBLE => Value::Double(f64::from_bits(value.bits)),
            abi::VALUE_TEXT => Value::Text(bytes_at(value.ptr.cast(), value.len)),
            abi::VALUE_SECRET => Value::Secret(bytes_at(value.ptr.cast(), value.len)),
            abi::VALUE_BYTES => Value::Bytes(bytes_at(value.ptr.cast(), value.len)),
            abi::VALUE_NODE => Value::Node(value.bits),
            abi::VALUE_LIST => Value::List(values_from_raw(value.ptr.cast(), value.len, closures)?),
            abi::VALUE_TEXTS => Value::Texts(
                slice_at(value.ptr.cast::<GnoblinStr>(), value.len)
                    .iter()
                    .map(|text| str_bytes(text))
                    .collect(),
            ),
            abi::VALUE_EFFECTS => Value::Effects(effects_from_raw(value.ptr.cast(), value.len)?),
            abi::VALUE_RECORD => Value::Record {
                class: value.bits as u32,
                fields: values_from_raw(value.ptr.cast(), value.len, closures)?,
            },
            abi::VALUE_OBJECT => Value::Object {
                class: value.len as u32,
                obj: value.bits,
            },
            abi::VALUE_FOREIGN_OBJECT => Value::Foreign {
                namespace: bytes_at(value.ptr.cast(), value.len),
                obj: value.bits,
            },
            abi::VALUE_ENUM => Value::Enum {
                class: value.len as u32,
                value: value.bits as u32,
            },
            abi::VALUE_CLOSURE => {
                let closure = value
                    .ptr
                    .cast::<GnoblinClosure>()
                    .as_ref()
                    .ok_or("a closure value with no payload")?;
                Value::Closure(closures.outgoing(closure)?)
            }
            other => return Err(format!("the value kind {other} cannot cross the bridge")),
        })
    }
}

/// The `n` values at `ptr`, copied.
///
/// # Safety
///
/// `ptr` is null (with `n` zero) or points at `n` well-formed values.
pub unsafe fn values_from_raw(
    ptr: *const GnoblinValue,
    n: usize,
    closures: &dyn Closures,
) -> Result<Vec<Value>, String> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() {
        return Err("a null array of values with a nonzero count".to_owned());
    }
    // SAFETY: the caller guarantees `n` readable values at `ptr`.
    let values = unsafe { std::slice::from_raw_parts(ptr, n) };
    values
        .iter()
        // SAFETY: each is a well-formed value, by the caller's guarantee.
        .map(|value| unsafe { value_from_raw(value, closures) })
        .collect()
}

/// The effect records at `ptr`, `n` of them, with the stride of the first record's `size`.
///
/// # Safety
///
/// `ptr` points at `n` records of the stride their `size` says, each readable with what it points at.
unsafe fn effects_from_raw(ptr: *const GnoblinEffect, n: usize) -> Result<Vec<Effect>, String> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() {
        return Err("a null list of effects with a nonzero count".to_owned());
    }
    // SAFETY: the first record is readable, by the caller's guarantee.
    let stride = unsafe { (*ptr).size } as usize;
    // The SDK on each end of the bridge is the same crate as this one, so its records are this struct; a shorter record comes from
    // somewhere else, and the core of the far end reads records of its own layout.
    if stride < size_of::<GnoblinEffect>() {
        return Err(format!(
            "an effect record of {stride} bytes, shorter than the {} the bridge carries",
            size_of::<GnoblinEffect>()
        ));
    }
    let mut out = Vec::with_capacity(n);
    for index in 0..n {
        // SAFETY: record `index` lies `index * stride` bytes on, inside the array the caller vouches for.
        let effect = unsafe { &*ptr.cast::<u8>().add(index * stride).cast::<GnoblinEffect>() };
        // SAFETY: the record's strings, parameters and passes are readable for their lengths.
        unsafe {
            out.push(Effect {
                kind: effect.kind,
                inset: effect.inset,
                frame: effect.frame,
                numbers: [
                    effect.brightness,
                    effect.contrast,
                    effect.saturation,
                    effect.offset_x,
                    effect.offset_y,
                    effect.blur_radius,
                    effect.spread,
                    effect.width,
                    effect.offset,
                ],
                colour: str_bytes(&effect.colour),
                source: str_bytes(&effect.source),
                params: slice_at(effect.params, effect.n_params),
                program: slice_at(effect.program, effect.n_program)
                    .iter()
                    .map(|pass| Pass {
                        downscale: pass.downscale,
                        source: str_bytes(&pass.source),
                        first: str_bytes(&pass.first),
                        second: str_bytes(&pass.second),
                        params: slice_at(pass.params, pass.n_params),
                    })
                    .collect(),
                pad: effect.pad,
            });
        }
    }
    Ok(out)
}

/// The raw form of `value`, pointing into `value` and `arena`; a closure id becomes the closure `closures` stands in with.
///
/// # Errors
///
/// A closure id names nothing on this end.
pub fn value_to_raw(value: &Value, arena: &Arena, closures: &dyn Closures) -> Result<GnoblinValue, String> {
    let null = core::ptr::null();
    Ok(match value {
        Value::None => none_value(),
        Value::Bool(flag) => raw(abi::VALUE_BOOL, u64::from(*flag), null, 0),
        Value::Int(number) => raw(abi::VALUE_INT, *number as u64, null, 0),
        Value::Uint(number) => raw(abi::VALUE_UINT, *number, null, 0),
        Value::Double(number) => raw(abi::VALUE_DOUBLE, number.to_bits(), null, 0),
        Value::Text(text) => raw(abi::VALUE_TEXT, 0, text.as_ptr().cast(), text.len()),
        Value::Secret(text) => raw(abi::VALUE_SECRET, 0, text.as_ptr().cast(), text.len()),
        Value::Bytes(bytes) => raw(abi::VALUE_BYTES, 0, bytes.as_ptr().cast(), bytes.len()),
        Value::Node(node) => raw(abi::VALUE_NODE, *node, null, 0),
        Value::List(items) => {
            let raws = values_to_raw(items, arena, closures)?;
            let len = raws.len();
            raw(abi::VALUE_LIST, 0, arena.values(raws).cast(), len)
        }
        Value::Texts(items) => {
            let strs: Vec<GnoblinStr> = items.iter().map(|item| str_of(item)).collect();
            let len = strs.len();
            raw(abi::VALUE_TEXTS, 0, arena.strs(strs).cast(), len)
        }
        Value::Effects(effects) => {
            let records: Vec<GnoblinEffect> = effects
                .iter()
                .map(|effect| {
                    let passes: Vec<GnoblinEffectPass> = effect
                        .program
                        .iter()
                        .map(|pass| GnoblinEffectPass {
                            size: size_of::<GnoblinEffectPass>() as u32,
                            downscale: pass.downscale,
                            source: str_of(&pass.source),
                            first: str_of(&pass.first),
                            second: str_of(&pass.second),
                            params: pass.params.as_ptr(),
                            n_params: pass.params.len(),
                        })
                        .collect();
                    let n_program = passes.len();
                    let passes = passes.into_boxed_slice();
                    let program = passes.as_ptr();
                    arena.passes.borrow_mut().push(passes);
                    let [
                        brightness,
                        contrast,
                        saturation,
                        offset_x,
                        offset_y,
                        blur_radius,
                        spread,
                        width,
                        offset,
                    ] = effect.numbers;
                    GnoblinEffect {
                        size: size_of::<GnoblinEffect>() as u32,
                        kind: effect.kind,
                        inset: effect.inset,
                        frame: effect.frame,
                        brightness,
                        contrast,
                        saturation,
                        offset_x,
                        offset_y,
                        blur_radius,
                        spread,
                        width,
                        offset,
                        colour: str_of(&effect.colour),
                        source: str_of(&effect.source),
                        params: effect.params.as_ptr(),
                        n_params: effect.params.len(),
                        program,
                        n_program,
                        pad: effect.pad,
                    }
                })
                .collect();
            let len = records.len();
            let records = records.into_boxed_slice();
            let ptr = records.as_ptr();
            arena.effects.borrow_mut().push(records);
            raw(abi::VALUE_EFFECTS, 0, ptr.cast(), len)
        }
        Value::Record { class, fields } => {
            let raws = values_to_raw(fields, arena, closures)?;
            let len = raws.len();
            raw(abi::VALUE_RECORD, u64::from(*class), arena.values(raws).cast(), len)
        }
        Value::Object { class, obj } => raw(abi::VALUE_OBJECT, *obj, null, *class as usize),
        Value::Foreign { namespace, obj } => raw(
            abi::VALUE_FOREIGN_OBJECT,
            *obj,
            namespace.as_ptr().cast(),
            namespace.len(),
        ),
        Value::Enum { class, value } => raw(abi::VALUE_ENUM, u64::from(*value), null, *class as usize),
        Value::Closure(id) => {
            let (invoke, user, drop_user) = closures.incoming(*id)?;
            let closure = Box::new(GnoblinClosure {
                size: size_of::<GnoblinClosure>() as u32,
                reserved: 0,
                invoke: Some(invoke),
                user,
                drop_user,
            });
            let ptr: *const GnoblinClosure = &*closure;
            arena.closures.borrow_mut().push(closure);
            raw(abi::VALUE_CLOSURE, 0, ptr.cast(), 0)
        }
    })
}

/// [`value_to_raw`] of each value.
///
/// # Errors
///
/// As [`value_to_raw`].
pub fn values_to_raw(values: &[Value], arena: &Arena, closures: &dyn Closures) -> Result<Vec<GnoblinValue>, String> {
    values
        .iter()
        .map(|value| value_to_raw(value, arena, closures))
        .collect()
}

// ---- the structs ---------------------------------------------------------------------------------------------------------------

/// `GnoblinTiming`, copied.
///
/// # Safety
///
/// `timing` is readable with its samples.
pub unsafe fn timing_from_raw(timing: &GnoblinTiming) -> Timing {
    Timing {
        seconds: timing.seconds,
        delay: timing.delay,
        tween: timing.tween,
        // SAFETY: forwarded.
        samples: unsafe { slice_at(timing.samples, timing.n_samples) },
    }
}

/// The raw `GnoblinTiming` of `timing`, pointing into it.
pub fn timing_to_raw(timing: &Timing) -> GnoblinTiming {
    GnoblinTiming {
        size: size_of::<GnoblinTiming>() as u32,
        reserved: 0,
        seconds: timing.seconds,
        delay: timing.delay,
        tween: timing.tween,
        samples: timing.samples.as_ptr(),
        n_samples: timing.samples.len(),
    }
}

/// `GnoblinClaim`, copied.
///
/// # Safety
///
/// `claim` is readable with its strings.
pub unsafe fn claim_from_raw(claim: &GnoblinClaim) -> Claim {
    // SAFETY: forwarded.
    unsafe {
        Claim {
            kind: claim.kind,
            flags: claim.flags,
            fingers: claim.fingers,
            subject: str_bytes(&claim.subject),
            device: str_bytes(&claim.device),
            node: claim.node,
        }
    }
}

/// The raw `GnoblinClaim` of `claim`, pointing into it.
pub fn claim_to_raw(claim: &Claim) -> GnoblinClaim {
    GnoblinClaim {
        size: size_of::<GnoblinClaim>() as u32,
        kind: claim.kind,
        flags: claim.flags,
        reserved: 0,
        fingers: claim.fingers,
        subject: str_of(&claim.subject),
        device: str_of(&claim.device),
        node: claim.node,
    }
}

/// `GnoblinSpawn`, copied.
///
/// # Safety
///
/// `spawn` is readable with its strings.
pub unsafe fn spawn_from_raw(spawn: &GnoblinSpawn) -> Spawn {
    // SAFETY: forwarded.
    unsafe {
        Spawn {
            stdout: spawn.stdout,
            stderr: spawn.stderr,
            cwd: str_bytes(&spawn.cwd),
            env: slice_at(spawn.env, spawn.n_env)
                .iter()
                .map(|pair| str_bytes(pair))
                .collect(),
            stdin: str_bytes(&spawn.stdin),
            output_limit: spawn.output_limit,
            timeout_ms: spawn.timeout_ms,
        }
    }
}

/// The raw `GnoblinSpawn` of `spawn`, pointing into it and `arena`.
pub fn spawn_to_raw(spawn: &Spawn, arena: &Arena) -> GnoblinSpawn {
    let env: Vec<GnoblinStr> = spawn.env.iter().map(|pair| str_of(pair)).collect();
    let n_env = env.len();
    GnoblinSpawn {
        size: size_of::<GnoblinSpawn>() as u32,
        stdout: spawn.stdout,
        stderr: spawn.stderr,
        reserved: 0,
        cwd: str_of(&spawn.cwd),
        env: arena.strs(env),
        n_env,
        stdin: str_of(&spawn.stdin),
        output_limit: spawn.output_limit,
        timeout_ms: spawn.timeout_ms,
    }
}

/// `GnoblinEvent`, copied.
///
/// # Safety
///
/// `event` is readable with its values.
pub unsafe fn event_from_raw(event: &GnoblinEvent, closures: &dyn Closures) -> Result<Event, String> {
    Ok(Event {
        class: event.class,
        signal: event.signal,
        node: event.node,
        // SAFETY: forwarded.
        values: unsafe { values_from_raw(event.values, event.n_values, closures) }?,
    })
}

/// `GnoblinNodeEvent`, copied.
///
/// # Safety
///
/// `event` is readable with its value.
pub unsafe fn node_event_from_raw(event: &GnoblinNodeEvent, closures: &dyn Closures) -> Result<NodeEvent, String> {
    Ok(NodeEvent {
        kind: event.kind,
        class: event.class,
        property: event.property,
        node: event.node,
        parent: event.parent,
        // SAFETY: forwarded.
        value: match unsafe { event.value.as_ref() } {
            // SAFETY: forwarded.
            Some(value) => Some(unsafe { value_from_raw(value, closures) }?),
            None => None,
        },
    })
}

/// `GnoblinAnswer`, copied.
///
/// # Safety
///
/// `answer` is readable with its strings.
pub unsafe fn answer_from_raw(answer: &GnoblinAnswer) -> Answer {
    // SAFETY: forwarded.
    unsafe {
        Answer {
            code: answer.code,
            result: str_bytes(&answer.result),
            error: str_bytes(&answer.error),
        }
    }
}

/// The raw `GnoblinAnswer` of `answer`, pointing into it.
pub fn answer_to_raw(answer: &Answer) -> GnoblinAnswer {
    GnoblinAnswer {
        size: size_of::<GnoblinAnswer>() as u32,
        code: answer.code,
        result: str_of(&answer.result),
        error: str_of(&answer.error),
    }
}

/// `GnoblinClaimEvent`, copied.
///
/// # Safety
///
/// `event` is readable with its strings.
pub unsafe fn claim_event_from_raw(event: &GnoblinClaimEvent) -> ClaimEvent {
    // SAFETY: forwarded.
    unsafe {
        ClaimEvent {
            kind: event.kind,
            claim: event.claim,
            state: str_bytes(&event.state),
            text: str_bytes(&event.text),
            fingers: event.fingers,
            button: event.button,
            numbers: [event.x, event.y, event.dx, event.dy, event.scale, event.rotation],
            time: event.time,
        }
    }
}

/// The raw `GnoblinClaimEvent` of `event`, pointing into it.
pub fn claim_event_to_raw(event: &ClaimEvent) -> GnoblinClaimEvent {
    let [x, y, dx, dy, scale, rotation] = event.numbers;
    GnoblinClaimEvent {
        size: size_of::<GnoblinClaimEvent>() as u32,
        kind: event.kind,
        claim: event.claim,
        state: str_of(&event.state),
        text: str_of(&event.text),
        fingers: event.fingers,
        button: event.button,
        x,
        y,
        dx,
        dy,
        scale,
        rotation,
        time: event.time,
    }
}

/// `GnoblinProcessExit`, copied.
///
/// # Safety
///
/// `exit` is readable with its strings.
pub unsafe fn exit_from_raw(exit: &GnoblinProcessExit) -> ProcessExit {
    // SAFETY: forwarded.
    unsafe {
        ProcessExit {
            has_code: exit.has_code,
            code: exit.code,
            timed_out: exit.timed_out,
            process: exit.process,
            signal: str_bytes(&exit.signal),
            stdout: str_bytes(&exit.stdout),
            stderr: str_bytes(&exit.stderr),
            truncated: exit.truncated,
        }
    }
}

/// The raw `GnoblinProcessExit` of `exit`, pointing into it.
pub fn exit_to_raw(exit: &ProcessExit) -> GnoblinProcessExit {
    GnoblinProcessExit {
        size: size_of::<GnoblinProcessExit>() as u32,
        has_code: exit.has_code,
        code: exit.code,
        timed_out: exit.timed_out,
        process: exit.process,
        signal: str_of(&exit.signal),
        stdout: str_of(&exit.stdout),
        stderr: str_of(&exit.stderr),
        truncated: exit.truncated,
        reserved: 0,
    }
}

/// `GnoblinMember`, copied.
///
/// # Safety
///
/// `member` is readable with its argument kinds and names.
pub unsafe fn member_from_raw(member: &GnoblinMember) -> Member {
    // SAFETY: forwarded.
    unsafe {
        Member {
            id: member.id,
            kind: member.kind,
            value_kind: member.value_kind,
            flags: member.flags,
            arg_kinds: slice_at(member.arg_kinds, member.arg_count as usize),
            arg_names: str_bytes(&member.arg_names),
        }
    }
}

/// `GnoblinCatalogEntry`, copied.
///
/// # Safety
///
/// `entry` is readable with its argument kinds and names.
pub unsafe fn catalog_entry_from_raw(entry: &GnoblinCatalogEntry) -> CatalogEntry {
    // SAFETY: forwarded.
    unsafe {
        CatalogEntry {
            entry: entry.entry,
            class: entry.class,
            member: entry.member,
            kind: entry.kind,
            flags: entry.flags,
            base: entry.base,
            value_kind: entry.value_kind,
            value_class: entry.value_class,
            arg_kinds: slice_at(entry.arg_kinds, entry.arg_count as usize),
            arg_names: str_bytes(&entry.arg_names),
            name: str_bytes(&entry.name),
        }
    }
}

/// The raw `GnoblinCatalogEntry` of `entry`, pointing into it.
pub fn catalog_entry_to_raw(entry: &CatalogEntry) -> GnoblinCatalogEntry {
    GnoblinCatalogEntry {
        size: size_of::<GnoblinCatalogEntry>() as u32,
        entry: entry.entry,
        class: entry.class,
        member: entry.member,
        kind: entry.kind,
        flags: entry.flags,
        base: entry.base,
        value_kind: entry.value_kind,
        value_class: entry.value_class,
        arg_count: u32::try_from(entry.arg_kinds.len()).unwrap_or(u32::MAX),
        arg_kinds: entry.arg_kinds.as_ptr(),
        arg_names: str_of(&entry.arg_names),
        name: str_of(&entry.name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Closures that cross as the address of their `user`, and come back as a function that is never called.
    struct ByUser;

    unsafe extern "C" fn never(_: *mut c_void, _: u32, _: *const GnoblinValue, _: usize, _: *mut GnoblinValue) -> i32 {
        abi::E_ERR
    }

    impl Closures for ByUser {
        fn outgoing(&self, closure: &GnoblinClosure) -> Result<u64, String> {
            Ok(closure.user as u64)
        }

        fn incoming(&self, id: u64) -> Result<RawClosure, String> {
            Ok((never, id as *mut c_void, None))
        }
    }

    #[test]
    fn a_value_survives_raw_and_back() {
        let value = Value::List(vec![
            Value::Text(b"title".to_vec()),
            Value::Texts(vec![b"a".to_vec(), b"bc".to_vec()]),
            Value::Record {
                class: 3,
                fields: vec![Value::Double(1.5), Value::Closure(0x40)],
            },
            Value::Effects(vec![Effect {
                kind: abi::EFFECT_PROGRAM,
                numbers: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
                colour: b"#000".to_vec(),
                params: vec![1.0, 2.0],
                program: vec![Pass {
                    downscale: 2,
                    first: b"a".to_vec(),
                    params: vec![3.0],
                    ..Pass::default()
                }],
                pad: 8.0,
                ..Effect::default()
            }]),
            Value::Foreign {
                namespace: b"gnoblin.model".to_vec(),
                obj: 9,
            },
        ]);
        let arena = Arena::new();
        let raw = value_to_raw(&value, &arena, &ByUser).expect("the value is raw");
        // SAFETY: `raw` points into `value` and `arena`, both alive.
        let back = unsafe { value_from_raw(&raw, &ByUser) }.expect("and back");
        assert_eq!(back, value);
    }
}
