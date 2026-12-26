//! The bytes on the bridge's socket, shared by the program (this crate) and the compositor (`gnoblin-core-impl`'s `bridge`).
//!
//! A frame is a 4-byte little-endian body length and the body; the body's first byte is the [`Message`]'s tag. Integers are
//! little-endian; text and bytes are a `u32` length and the bytes; a list is a `u32` count and its items. Nothing here touches a
//! pointer: [`crate::bridge::raw`] turns the C ABI's structs into these and back. `DESIGN.md` beside `gnoblin-bridge-client` has the whole protocol.

use std::fmt;

/// The bridge protocol's major: a host refuses a program of another major, naming both.
pub const MAJOR: u16 = 1;
/// The bridge protocol's minor: both sides use the smaller of theirs.
pub const MINOR: u16 = 0;

/// The variable that names the inherited descriptor of the bridge's socket.
pub const FD_VARIABLE: &str = "GNOBLIN_PLUGIN_FD";
/// The variable that names the plugin: its block's name in `config.kdl`.
pub const NAME_VARIABLE: &str = "GNOBLIN_PLUGIN_NAME";
/// The descriptor number the host gives the program its end of the socket under.
pub const INHERITED_FD: i32 = 3;

/// The largest body a frame may have. More is a protocol error.
pub const MAX_FRAME: usize = 64 << 20;

/// A namespace of the object protocol, as an operation numbers it.
pub const NAMESPACES: [&str; 3] = ["gnoblin.model", "gnoblin.std", "gnoblin.services"];

/// The operations a [`Message::Call`] or [`Message::Notify`] names.
///
/// An operation of the core table is the index of its field in `GnoblinApi` (`ctx_info` is 0). An operation of a namespace's object
/// table is [`OBJECT`] plus 32 times the namespace's index in [`NAMESPACES`] plus the index of its field in `GnoblinObjectApi`
/// (`class_id` is 0).
pub mod op {
    pub const CTX_INFO: u16 = 0;
    pub const LOG: u16 = 1;
    pub const REPORT_PANIC: u16 = 2;
    pub const ON_SHUTDOWN: u16 = 4;
    pub const REQUEST_RELOAD: u16 = 5;
    pub const REQUEST_EXIT: u16 = 6;
    pub const CATALOG_CLASS: u16 = 9;
    pub const CATALOG_MEMBER: u16 = 10;
    pub const CATALOG_EACH: u16 = 11;
    pub const ON_SIGNAL: u16 = 12;
    pub const REMOVE: u16 = 13;
    pub const STATS: u16 = 16;
    pub const TREE_ATTACH: u16 = 17;
    pub const TREE_ROOT: u16 = 18;
    pub const NODE_EXISTS: u16 = 19;
    pub const NODE_CLASS: u16 = 20;
    pub const NODE_PARENT: u16 = 21;
    pub const NODE_CHILDREN: u16 = 22;
    pub const NODE_GET: u16 = 23;
    pub const CLASS_NAME: u16 = 24;
    pub const WRITE_CREATE: u16 = 25;
    pub const WRITE_DESTROY: u16 = 26;
    pub const WRITE_INSERT: u16 = 27;
    pub const WRITE_SET: u16 = 28;
    pub const WRITE_CALL: u16 = 29;
    pub const FLUSH: u16 = 30;
    pub const CANCEL: u16 = 31;
    pub const ON_CHANGE: u16 = 32;
    pub const ON_NODE_CREATED: u16 = 33;
    pub const ON_NODE_DESTROYED: u16 = 34;
    pub const CLAIM: u16 = 35;
    pub const TIMER_ADD: u16 = 36;
    pub const SPAWN: u16 = 37;
    pub const PROC_KILL: u16 = 38;
    pub const STATE_PUT: u16 = 39;
    pub const STATE_GET: u16 = 40;
    pub const NODE_ADOPT: u16 = 41;
    pub const WRITE_SET_TIMED: u16 = 42;
    pub const CLASS_NODES: u16 = 48;
    pub const SETTING_SET: u16 = 50;
    pub const REPORT_CONFIG: u16 = 51;
    pub const REPORT_CONFIG_REJECTED: u16 = 52;
    pub const CALL: u16 = 54;
    pub const SUBSCRIBE: u16 = 55;
    pub const OBJECT_API: u16 = 56;
    pub const NODE_EFFECTS_SERIAL: u16 = 58;
    pub const TAKE_NOTICES: u16 = 59;
    pub const NEXT_TIMER: u16 = 60;
    pub const OPERATION_BEGIN: u16 = 61;
    pub const OPERATION_FINISH: u16 = 62;
    pub const EXPORT_REGISTER: u16 = 63;
    pub const CONFIG_BLOCK: u16 = 64;
    pub const ON_CONFIG: u16 = 65;
    pub const EXPORT_CALL: u16 = 66;
    pub const EVENT_SUBSCRIBE: u16 = 73;
    pub const EVENT_EMIT: u16 = 74;
    pub const UPTIME_MS: u16 = 76;

    /// The first operation of the object tables.
    pub const OBJECT: u16 = 128;
    pub const CLASS_ID: u16 = 0;
    pub const MEMBER_ID: u16 = 1;
    pub const OBJ_CATALOG_EACH: u16 = 2;
    pub const CREATE: u16 = 3;
    pub const DESTROY: u16 = 4;
    pub const RELEASE: u16 = 5;
    pub const GET: u16 = 6;
    pub const SET: u16 = 7;
    pub const UPDATE: u16 = 8;
    pub const SET_TIMED: u16 = 9;
    pub const OBJ_CALL: u16 = 10;
    pub const CALL_STATIC: u16 = 11;
    pub const LISTEN: u16 = 12;
    pub const UNLISTEN: u16 = 13;
    pub const IMPLEMENT: u16 = 14;
    pub const CLASS_OF: u16 = 15;
    pub const RETAIN: u16 = 18;

    /// The operation `field` of the object table of namespace `namespace`.
    pub const fn object(namespace: u8, field: u16) -> u16 {
        OBJECT + namespace as u16 * 32 + field
    }

    /// The namespace and the field of an object operation, `None` for an operation of the core table.
    pub const fn split(op: u16) -> Option<(u8, u16)> {
        if op < OBJECT {
            return None;
        }
        let rest = op - OBJECT;
        Some(((rest / 32) as u8, rest % 32))
    }
}

/// What a host proxy runs in the program, as [`Message::Invoke`] says.
pub mod kind {
    /// `GnoblinShutdownFn`: no payload.
    pub const SHUTDOWN: u8 = 1;
    /// `GnoblinEventFn`: an [`Event`](super::Event).
    pub const EVENT: u8 = 2;
    /// `GnoblinNodeFn`: a [`NodeEvent`](super::NodeEvent).
    pub const NODE: u8 = 3;
    /// `GnoblinAnswerFn`: an [`Answer`](super::Answer).
    pub const ANSWER: u8 = 4;
    /// `GnoblinClaimFn`: a [`ClaimEvent`](super::ClaimEvent).
    pub const CLAIM: u8 = 5;
    /// `GnoblinTimerFn`: no payload.
    pub const TIMER: u8 = 6;
    /// `GnoblinExitFn`: a [`ProcessExit`](super::ProcessExit).
    pub const EXIT: u8 = 7;
    /// `GnoblinInvokeFn`: a member and its arguments.
    pub const INVOKE: u8 = 8;
    /// `on_config`'s `GnoblinShutdownFn`, which the host sends after a [`Message::Config`](super::Message::Config).
    pub const CONFIG: u8 = 9;
}

/// Something on the socket is not what the protocol says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireError(pub String);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WireError {}

/// What decoding gives.
pub type Res<T> = Result<T, WireError>;

/// Appends the protocol's encodings to a buffer.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    /// An empty buffer.
    pub fn new() -> Writer {
        Writer::default()
    }

    /// The bytes written.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }

    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.buf.push(value);
        self
    }

    pub fn u16(&mut self, value: u16) -> &mut Self {
        self.buf.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.buf.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn i32(&mut self, value: i32) -> &mut Self {
        self.buf.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.buf.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn i64(&mut self, value: i64) -> &mut Self {
        self.buf.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn f64(&mut self, value: f64) -> &mut Self {
        self.u64(value.to_bits())
    }

    pub fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.u32(u32::try_from(value.len()).unwrap_or(u32::MAX));
        self.buf.extend_from_slice(value);
        self
    }

    pub fn str(&mut self, value: &str) -> &mut Self {
        self.bytes(value.as_bytes())
    }

    pub fn u64s(&mut self, values: &[u64]) -> &mut Self {
        self.u32(u32::try_from(values.len()).unwrap_or(u32::MAX));
        for value in values {
            self.u64(*value);
        }
        self
    }

    pub fn f64s(&mut self, values: &[f64]) -> &mut Self {
        self.u32(u32::try_from(values.len()).unwrap_or(u32::MAX));
        for value in values {
            self.f64(*value);
        }
        self
    }

    pub fn value(&mut self, value: &Value) -> &mut Self {
        value.write(self);
        self
    }

    pub fn values(&mut self, values: &[Value]) -> &mut Self {
        self.u32(u32::try_from(values.len()).unwrap_or(u32::MAX));
        for value in values {
            value.write(self);
        }
        self
    }
}

/// Reads the protocol's encodings from a body.
pub struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// A reader at the start of `buf`.
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, at: 0 }
    }

    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.buf.len())
            .ok_or_else(|| WireError(format!("a body ends after {} bytes, {n} more were wanted", self.at)))?;
        let bytes = &self.buf[self.at..end];
        self.at = end;
        Ok(bytes)
    }

    fn array<const N: usize>(&mut self) -> Res<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Res<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Res<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> Res<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Res<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub fn i64(&mut self) -> Res<i64> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    pub fn f64(&mut self) -> Res<f64> {
        Ok(f64::from_bits(self.u64()?))
    }

    /// A count, checked against what is left so a forged count cannot ask for a huge allocation.
    fn count(&mut self, item: usize) -> Res<usize> {
        let count = self.u32()? as usize;
        if count.saturating_mul(item.max(1)) > self.buf.len() - self.at {
            return Err(WireError(format!("a list of {count} items is longer than its body")));
        }
        Ok(count)
    }

    pub fn bytes(&mut self) -> Res<Vec<u8>> {
        let len = self.count(1)?;
        Ok(self.take(len)?.to_vec())
    }

    pub fn str(&mut self) -> Res<String> {
        String::from_utf8(self.bytes()?).map_err(|_| WireError("text that is not UTF-8".to_owned()))
    }

    pub fn u64s(&mut self) -> Res<Vec<u64>> {
        let count = self.count(8)?;
        (0..count).map(|_| self.u64()).collect()
    }

    pub fn f64s(&mut self) -> Res<Vec<f64>> {
        let count = self.count(8)?;
        (0..count).map(|_| self.f64()).collect()
    }

    pub fn value(&mut self) -> Res<Value> {
        Value::read(self, 0)
    }

    pub fn values(&mut self) -> Res<Vec<Value>> {
        let count = self.count(1)?;
        (0..count).map(|_| Value::read(self, 0)).collect()
    }

    /// Fails unless every byte was read: a body longer than its message is malformed.
    pub fn end(&self) -> Res<()> {
        if self.at == self.buf.len() {
            Ok(())
        } else {
            Err(WireError(format!(
                "{} bytes left over after a message",
                self.buf.len() - self.at
            )))
        }
    }
}

/// How deep values may nest: a list of lists of ... deeper than this is a protocol error, not a stack overflow.
const MAX_DEPTH: u32 = 64;

/// A value of the C ABI (`GnoblinValue`), owned. Text stays bytes: whether they are UTF-8 is the receiving library's to check, as in
/// process.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    Text(Vec<u8>),
    Secret(Vec<u8>),
    Bytes(Vec<u8>),
    Node(u64),
    List(Vec<Value>),
    Texts(Vec<Vec<u8>>),
    Effects(Vec<Effect>),
    Record {
        class: u32,
        fields: Vec<Value>,
    },
    Object {
        class: u32,
        obj: u64,
    },
    Foreign {
        namespace: Vec<u8>,
        obj: u64,
    },
    Enum {
        class: u32,
        value: u32,
    },
    /// A closure of the program, by its remote id.
    Closure(u64),
}

/// One record of a node's `effects` (`GnoblinEffect`), field by field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effect {
    pub kind: u32,
    pub inset: u32,
    pub frame: u32,
    /// `brightness`, `contrast`, `saturation`, `offset_x`, `offset_y`, `blur_radius`, `spread`, `width`, `offset`.
    pub numbers: [f64; 9],
    pub colour: Vec<u8>,
    pub source: Vec<u8>,
    pub params: Vec<f64>,
    pub program: Vec<Pass>,
    pub pad: f64,
}

/// One pass of an effect program (`GnoblinEffectPass`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pass {
    pub downscale: u32,
    pub source: Vec<u8>,
    pub first: Vec<u8>,
    pub second: Vec<u8>,
    pub params: Vec<f64>,
}

impl Value {
    fn write(&self, w: &mut Writer) {
        match self {
            Value::None => {
                w.u8(0);
            }
            Value::Bool(value) => {
                w.u8(1).u8(u8::from(*value));
            }
            Value::Int(value) => {
                w.u8(2).i64(*value);
            }
            Value::Uint(value) => {
                w.u8(3).u64(*value);
            }
            Value::Double(value) => {
                w.u8(4).f64(*value);
            }
            Value::Text(value) => {
                w.u8(5).bytes(value);
            }
            Value::Secret(value) => {
                w.u8(6).bytes(value);
            }
            Value::Bytes(value) => {
                w.u8(7).bytes(value);
            }
            Value::Node(value) => {
                w.u8(8).u64(*value);
            }
            Value::List(items) => {
                w.u8(9).values(items);
            }
            Value::Texts(items) => {
                w.u8(10).u32(u32::try_from(items.len()).unwrap_or(u32::MAX));
                for item in items {
                    w.bytes(item);
                }
            }
            Value::Effects(effects) => {
                w.u8(11).u32(u32::try_from(effects.len()).unwrap_or(u32::MAX));
                for effect in effects {
                    w.u32(effect.kind).u32(effect.inset).u32(effect.frame);
                    for number in effect.numbers {
                        w.f64(number);
                    }
                    w.bytes(&effect.colour).bytes(&effect.source).f64s(&effect.params);
                    w.u32(u32::try_from(effect.program.len()).unwrap_or(u32::MAX));
                    for pass in &effect.program {
                        w.u32(pass.downscale)
                            .bytes(&pass.source)
                            .bytes(&pass.first)
                            .bytes(&pass.second)
                            .f64s(&pass.params);
                    }
                    w.f64(effect.pad);
                }
            }
            Value::Record { class, fields } => {
                w.u8(12).u32(*class).values(fields);
            }
            Value::Object { class, obj } => {
                w.u8(13).u32(*class).u64(*obj);
            }
            Value::Foreign { namespace, obj } => {
                w.u8(14).bytes(namespace).u64(*obj);
            }
            Value::Enum { class, value } => {
                w.u8(15).u32(*class).u32(*value);
            }
            Value::Closure(id) => {
                w.u8(16).u64(*id);
            }
        }
    }

    fn read(r: &mut Reader<'_>, depth: u32) -> Res<Value> {
        if depth > MAX_DEPTH {
            return Err(WireError(format!("values nested deeper than {MAX_DEPTH}")));
        }
        let nested = |r: &mut Reader<'_>| -> Res<Vec<Value>> {
            let count = r.count(1)?;
            (0..count).map(|_| Value::read(r, depth + 1)).collect()
        };
        Ok(match r.u8()? {
            0 => Value::None,
            1 => Value::Bool(r.u8()? != 0),
            2 => Value::Int(r.i64()?),
            3 => Value::Uint(r.u64()?),
            4 => Value::Double(r.f64()?),
            5 => Value::Text(r.bytes()?),
            6 => Value::Secret(r.bytes()?),
            7 => Value::Bytes(r.bytes()?),
            8 => Value::Node(r.u64()?),
            9 => Value::List(nested(r)?),
            10 => {
                let count = r.count(4)?;
                Value::Texts((0..count).map(|_| r.bytes()).collect::<Res<_>>()?)
            }
            11 => {
                let count = r.count(4)?;
                let mut effects = Vec::with_capacity(count);
                for _ in 0..count {
                    let mut effect = Effect {
                        kind: r.u32()?,
                        inset: r.u32()?,
                        frame: r.u32()?,
                        ..Effect::default()
                    };
                    for number in &mut effect.numbers {
                        *number = r.f64()?;
                    }
                    effect.colour = r.bytes()?;
                    effect.source = r.bytes()?;
                    effect.params = r.f64s()?;
                    let passes = r.count(4)?;
                    for _ in 0..passes {
                        effect.program.push(Pass {
                            downscale: r.u32()?,
                            source: r.bytes()?,
                            first: r.bytes()?,
                            second: r.bytes()?,
                            params: r.f64s()?,
                        });
                    }
                    effect.pad = r.f64()?;
                    effects.push(effect);
                }
                Value::Effects(effects)
            }
            12 => Value::Record {
                class: r.u32()?,
                fields: nested(r)?,
            },
            13 => Value::Object {
                class: r.u32()?,
                obj: r.u64()?,
            },
            14 => Value::Foreign {
                namespace: r.bytes()?,
                obj: r.u64()?,
            },
            15 => Value::Enum {
                class: r.u32()?,
                value: r.u32()?,
            },
            16 => Value::Closure(r.u64()?),
            tag => return Err(WireError(format!("no value has the tag {tag}"))),
        })
    }

    /// Every closure id in the value, depth first.
    pub fn closures(&self, out: &mut Vec<u64>) {
        match self {
            Value::Closure(id) => out.push(*id),
            Value::List(items) | Value::Record { fields: items, .. } => {
                for item in items {
                    item.closures(out);
                }
            }
            _ => {}
        }
    }
}

/// The last failure of an object table, as data (`GnoblinFailure`); `kind` 0 when the call did not fail that way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub kind: u32,
    pub code: i32,
    pub reason: String,
    pub target: String,
    pub words: String,
}

/// One message of the protocol. `DESIGN.md` says who sends which.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Hello {
        major: u16,
        minor: u16,
        abi_major: u32,
        abi_minor: u32,
        name: String,
    },
    Welcome {
        minor: u16,
        ctx: u64,
        /// The byte size of the host's `GnoblinApi`: the functions the program's table may offer.
        api_size: u32,
        abi_minor: u32,
        /// The catalog hashes of `gnoblin.model`, `gnoblin.std` and `gnoblin.services` (zero for a library the host has not).
        hashes: [u64; 3],
        /// The plugin's block of `config.kdl`, as `config_block` gives it.
        block: Vec<u8>,
    },
    Refused {
        reason: String,
    },
    Call {
        seq: u32,
        op: u16,
        args: Vec<u8>,
    },
    Reply {
        seq: u32,
        rc: i32,
        out: Vec<u8>,
        error: String,
        failure: Failure,
    },
    Ready {
        rc: i32,
        error: String,
    },
    Notify {
        op: u16,
        args: Vec<u8>,
    },
    Answer {
        token: u64,
        rc: i32,
        value: Value,
    },
    Invoke {
        id: u64,
        kind: u8,
        token: u64,
        payload: Vec<u8>,
    },
    Drop {
        id: u64,
    },
    Config {
        block: Vec<u8>,
    },
    Stop,
}

impl Message {
    /// The message as one frame: its length, then its body.
    pub fn frame(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(0);
        match self {
            Message::Hello {
                major,
                minor,
                abi_major,
                abi_minor,
                name,
            } => {
                w.u8(1)
                    .u16(*major)
                    .u16(*minor)
                    .u32(*abi_major)
                    .u32(*abi_minor)
                    .str(name);
            }
            Message::Welcome {
                minor,
                ctx,
                api_size,
                abi_minor,
                hashes,
                block,
            } => {
                w.u8(2).u16(*minor).u64(*ctx).u32(*api_size).u32(*abi_minor);
                for hash in hashes {
                    w.u64(*hash);
                }
                w.bytes(block);
            }
            Message::Refused { reason } => {
                w.u8(3).str(reason);
            }
            Message::Call { seq, op, args } => {
                w.u8(4).u32(*seq).u16(*op).bytes(args);
            }
            Message::Reply {
                seq,
                rc,
                out,
                error,
                failure,
            } => {
                w.u8(5).u32(*seq).i32(*rc).bytes(out).str(error);
                w.u32(failure.kind)
                    .i32(failure.code)
                    .str(&failure.reason)
                    .str(&failure.target)
                    .str(&failure.words);
            }
            Message::Ready { rc, error } => {
                w.u8(6).i32(*rc).str(error);
            }
            Message::Notify { op, args } => {
                w.u8(7).u16(*op).bytes(args);
            }
            Message::Answer { token, rc, value } => {
                w.u8(8).u64(*token).i32(*rc).value(value);
            }
            Message::Invoke {
                id,
                kind,
                token,
                payload,
            } => {
                w.u8(9).u64(*id).u8(*kind).u64(*token).bytes(payload);
            }
            Message::Drop { id } => {
                w.u8(10).u64(*id);
            }
            Message::Config { block } => {
                w.u8(11).bytes(block);
            }
            Message::Stop => {
                w.u8(12);
            }
        }
        let mut frame = w.finish();
        let len = u32::try_from(frame.len() - 4).unwrap_or(u32::MAX);
        frame[..4].copy_from_slice(&len.to_le_bytes());
        frame
    }

    /// The message a frame's body holds.
    ///
    /// # Errors
    ///
    /// The body is not one message of the protocol.
    pub fn decode(body: &[u8]) -> Res<Message> {
        let mut r = Reader::new(body);
        let message = match r.u8()? {
            1 => Message::Hello {
                major: r.u16()?,
                minor: r.u16()?,
                abi_major: r.u32()?,
                abi_minor: r.u32()?,
                name: r.str()?,
            },
            2 => Message::Welcome {
                minor: r.u16()?,
                ctx: r.u64()?,
                api_size: r.u32()?,
                abi_minor: r.u32()?,
                hashes: [r.u64()?, r.u64()?, r.u64()?],
                block: r.bytes()?,
            },
            3 => Message::Refused { reason: r.str()? },
            4 => Message::Call {
                seq: r.u32()?,
                op: r.u16()?,
                args: r.bytes()?,
            },
            5 => Message::Reply {
                seq: r.u32()?,
                rc: r.i32()?,
                out: r.bytes()?,
                error: r.str()?,
                failure: Failure {
                    kind: r.u32()?,
                    code: r.i32()?,
                    reason: r.str()?,
                    target: r.str()?,
                    words: r.str()?,
                },
            },
            6 => Message::Ready {
                rc: r.i32()?,
                error: r.str()?,
            },
            7 => Message::Notify {
                op: r.u16()?,
                args: r.bytes()?,
            },
            8 => Message::Answer {
                token: r.u64()?,
                rc: r.i32()?,
                value: r.value()?,
            },
            9 => Message::Invoke {
                id: r.u64()?,
                kind: r.u8()?,
                token: r.u64()?,
                payload: r.bytes()?,
            },
            10 => Message::Drop { id: r.u64()? },
            11 => Message::Config { block: r.bytes()? },
            12 => Message::Stop,
            tag => return Err(WireError(format!("no message has the tag {tag}"))),
        };
        r.end()?;
        Ok(message)
    }
}

/// Bytes read from the socket, cut into messages.
#[derive(Default)]
pub struct Frames {
    buf: Vec<u8>,
}

impl Frames {
    /// No bytes yet.
    pub fn new() -> Frames {
        Frames::default()
    }

    /// Adds bytes read from the socket.
    pub fn extend(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole message, `None` when its bytes have not all arrived.
    ///
    /// # Errors
    ///
    /// A frame is longer than [`MAX_FRAME`], or its body is not a message.
    pub fn pop(&mut self) -> Res<Option<Message>> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > MAX_FRAME {
            return Err(WireError(format!(
                "a frame of {len} bytes is over the limit of {MAX_FRAME}"
            )));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let message = Message::decode(&self.buf[4..4 + len]);
        self.buf.drain(..4 + len);
        message.map(Some)
    }
}

// ---- the plain forms of the structs that cross ---------------------------------------------------------------------------------

/// `GnoblinCtxInfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CtxInfo {
    pub generation: u64,
    pub reload_count: u32,
    pub isolate: u32,
    pub module_path: Vec<u8>,
    pub state_dir: Vec<u8>,
}

/// `GnoblinMember`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Member {
    pub id: u32,
    pub kind: u32,
    pub value_kind: u32,
    pub flags: u32,
    pub arg_kinds: Vec<u32>,
    pub arg_names: Vec<u8>,
}

impl Member {
    pub fn write(&self, w: &mut Writer) {
        w.u32(self.id).u32(self.kind).u32(self.value_kind).u32(self.flags);
        w.u32(u32::try_from(self.arg_kinds.len()).unwrap_or(u32::MAX));
        for kind in &self.arg_kinds {
            w.u32(*kind);
        }
        w.bytes(&self.arg_names);
    }

    pub fn read(r: &mut Reader<'_>) -> Res<Member> {
        let (id, kind, value_kind, flags) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
        let count = r.count(4)?;
        let arg_kinds = (0..count).map(|_| r.u32()).collect::<Res<_>>()?;
        Ok(Member {
            id,
            kind,
            value_kind,
            flags,
            arg_kinds,
            arg_names: r.bytes()?,
        })
    }
}

/// `GnoblinCatalogEntry`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogEntry {
    pub entry: u32,
    pub class: u32,
    pub member: u32,
    pub kind: u32,
    pub flags: u32,
    pub base: u32,
    pub value_kind: u32,
    pub value_class: u32,
    pub arg_kinds: Vec<u32>,
    pub arg_names: Vec<u8>,
    pub name: Vec<u8>,
}

impl CatalogEntry {
    pub fn write(&self, w: &mut Writer) {
        for field in [
            self.entry,
            self.class,
            self.member,
            self.kind,
            self.flags,
            self.base,
            self.value_kind,
            self.value_class,
        ] {
            w.u32(field);
        }
        w.u32(u32::try_from(self.arg_kinds.len()).unwrap_or(u32::MAX));
        for kind in &self.arg_kinds {
            w.u32(*kind);
        }
        w.bytes(&self.arg_names).bytes(&self.name);
    }

    pub fn read(r: &mut Reader<'_>) -> Res<CatalogEntry> {
        let mut fields = [0u32; 8];
        for field in &mut fields {
            *field = r.u32()?;
        }
        let count = r.count(4)?;
        let arg_kinds = (0..count).map(|_| r.u32()).collect::<Res<_>>()?;
        Ok(CatalogEntry {
            entry: fields[0],
            class: fields[1],
            member: fields[2],
            kind: fields[3],
            flags: fields[4],
            base: fields[5],
            value_kind: fields[6],
            value_class: fields[7],
            arg_kinds,
            arg_names: r.bytes()?,
            name: r.bytes()?,
        })
    }
}

/// `GnoblinTiming`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    pub seconds: f64,
    pub delay: f64,
    pub tween: u64,
    pub samples: Vec<f64>,
}

impl Timing {
    pub fn write(&self, w: &mut Writer) {
        w.f64(self.seconds).f64(self.delay).u64(self.tween).f64s(&self.samples);
    }

    pub fn read(r: &mut Reader<'_>) -> Res<Timing> {
        Ok(Timing {
            seconds: r.f64()?,
            delay: r.f64()?,
            tween: r.u64()?,
            samples: r.f64s()?,
        })
    }
}

/// `GnoblinClaim`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Claim {
    pub kind: u32,
    pub flags: u32,
    pub fingers: i64,
    pub subject: Vec<u8>,
    pub device: Vec<u8>,
    pub node: u64,
}

impl Claim {
    pub fn write(&self, w: &mut Writer) {
        w.u32(self.kind)
            .u32(self.flags)
            .i64(self.fingers)
            .bytes(&self.subject)
            .bytes(&self.device)
            .u64(self.node);
    }

    pub fn read(r: &mut Reader<'_>) -> Res<Claim> {
        Ok(Claim {
            kind: r.u32()?,
            flags: r.u32()?,
            fingers: r.i64()?,
            subject: r.bytes()?,
            device: r.bytes()?,
            node: r.u64()?,
        })
    }
}

/// `GnoblinSpawn`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spawn {
    pub stdout: u32,
    pub stderr: u32,
    pub cwd: Vec<u8>,
    pub env: Vec<Vec<u8>>,
    pub stdin: Vec<u8>,
    pub output_limit: u64,
    pub timeout_ms: f64,
}

impl Spawn {
    pub fn write(&self, w: &mut Writer) {
        w.u32(self.stdout).u32(self.stderr).bytes(&self.cwd);
        w.u32(u32::try_from(self.env.len()).unwrap_or(u32::MAX));
        for pair in &self.env {
            w.bytes(pair);
        }
        w.bytes(&self.stdin).u64(self.output_limit).f64(self.timeout_ms);
    }

    pub fn read(r: &mut Reader<'_>) -> Res<Spawn> {
        let (stdout, stderr, cwd) = (r.u32()?, r.u32()?, r.bytes()?);
        let count = r.count(4)?;
        let env = (0..count).map(|_| r.bytes()).collect::<Res<_>>()?;
        Ok(Spawn {
            stdout,
            stderr,
            cwd,
            env,
            stdin: r.bytes()?,
            output_limit: r.u64()?,
            timeout_ms: r.f64()?,
        })
    }
}

/// `GnoblinEvent`'s payload.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub class: u32,
    pub signal: u32,
    pub node: u64,
    pub values: Vec<Value>,
}

/// `GnoblinNodeEvent`'s payload.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeEvent {
    pub kind: u32,
    pub class: u32,
    pub property: u32,
    pub node: u64,
    pub parent: u64,
    pub value: Option<Value>,
}

/// `GnoblinAnswer`'s payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub code: i32,
    pub result: Vec<u8>,
    pub error: Vec<u8>,
}

/// `GnoblinClaimEvent`'s payload.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaimEvent {
    pub kind: u32,
    pub claim: i64,
    pub state: Vec<u8>,
    pub text: Vec<u8>,
    pub fingers: i64,
    pub button: i64,
    pub numbers: [f64; 6],
    pub time: i64,
}

/// `GnoblinProcessExit`'s payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessExit {
    pub has_code: u32,
    pub code: i32,
    pub timed_out: u32,
    pub process: u64,
    pub signal: Vec<u8>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: u32,
}

/// What an [`Message::Invoke`] carries, by its kind.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    None,
    Event(Event),
    Node(NodeEvent),
    Answer(Answer),
    Claim(ClaimEvent),
    Exit(ProcessExit),
    Invoke { member: u32, args: Vec<Value> },
}

impl Payload {
    /// The payload's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Payload::None => {}
            Payload::Event(event) => {
                w.u32(event.class)
                    .u32(event.signal)
                    .u64(event.node)
                    .values(&event.values);
            }
            Payload::Node(event) => {
                w.u32(event.kind)
                    .u32(event.class)
                    .u32(event.property)
                    .u64(event.node)
                    .u64(event.parent);
                match &event.value {
                    Some(value) => w.u8(1).value(value),
                    None => w.u8(0),
                };
            }
            Payload::Answer(answer) => {
                w.i32(answer.code).bytes(&answer.result).bytes(&answer.error);
            }
            Payload::Claim(event) => {
                w.u32(event.kind)
                    .i64(event.claim)
                    .bytes(&event.state)
                    .bytes(&event.text)
                    .i64(event.fingers)
                    .i64(event.button);
                for number in event.numbers {
                    w.f64(number);
                }
                w.i64(event.time);
            }
            Payload::Exit(exit) => {
                w.u32(exit.has_code)
                    .i32(exit.code)
                    .u32(exit.timed_out)
                    .u64(exit.process)
                    .bytes(&exit.signal)
                    .bytes(&exit.stdout)
                    .bytes(&exit.stderr)
                    .u32(exit.truncated);
            }
            Payload::Invoke { member, args } => {
                w.u32(*member).values(args);
            }
        }
        w.finish()
    }

    /// The payload of an invoke of `kind`.
    ///
    /// # Errors
    ///
    /// The bytes are not that kind's payload.
    pub fn decode(kind: u8, bytes: &[u8]) -> Res<Payload> {
        let mut r = Reader::new(bytes);
        let payload = match kind {
            self::kind::SHUTDOWN | self::kind::TIMER | self::kind::CONFIG => Payload::None,
            self::kind::EVENT => Payload::Event(Event {
                class: r.u32()?,
                signal: r.u32()?,
                node: r.u64()?,
                values: r.values()?,
            }),
            self::kind::NODE => Payload::Node(NodeEvent {
                kind: r.u32()?,
                class: r.u32()?,
                property: r.u32()?,
                node: r.u64()?,
                parent: r.u64()?,
                value: match r.u8()? {
                    0 => None,
                    _ => Some(r.value()?),
                },
            }),
            self::kind::ANSWER => Payload::Answer(Answer {
                code: r.i32()?,
                result: r.bytes()?,
                error: r.bytes()?,
            }),
            self::kind::CLAIM => {
                let mut event = ClaimEvent {
                    kind: r.u32()?,
                    claim: r.i64()?,
                    state: r.bytes()?,
                    text: r.bytes()?,
                    fingers: r.i64()?,
                    button: r.i64()?,
                    ..ClaimEvent::default()
                };
                for number in &mut event.numbers {
                    *number = r.f64()?;
                }
                event.time = r.i64()?;
                Payload::Claim(event)
            }
            self::kind::EXIT => Payload::Exit(ProcessExit {
                has_code: r.u32()?,
                code: r.i32()?,
                timed_out: r.u32()?,
                process: r.u64()?,
                signal: r.bytes()?,
                stdout: r.bytes()?,
                stderr: r.bytes()?,
                truncated: r.u32()?,
            }),
            self::kind::INVOKE => Payload::Invoke {
                member: r.u32()?,
                args: r.values()?,
            },
            other => return Err(WireError(format!("no callback has the kind {other}"))),
        };
        r.end()?;
        Ok(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(message: Message) {
        let frame = message.frame();
        let mut frames = Frames::new();
        // Byte by byte: a frame that arrives in pieces is read whole once its last byte is there.
        for (at, byte) in frame.iter().enumerate() {
            assert_eq!(frames.pop(), Ok(None), "nothing before byte {at}");
            frames.extend(&[*byte]);
        }
        assert_eq!(frames.pop(), Ok(Some(message)));
        assert_eq!(frames.pop(), Ok(None));
    }

    #[test]
    fn every_message_reads_back_as_it_was_written() {
        let effect = Effect {
            kind: 7,
            numbers: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
            colour: b"#fff".to_vec(),
            params: vec![0.5],
            program: vec![Pass {
                downscale: 2,
                source: b"fn main() {}".to_vec(),
                ..Pass::default()
            }],
            pad: 4.0,
            ..Effect::default()
        };
        let value = Value::List(vec![
            Value::None,
            Value::Bool(true),
            Value::Int(-3),
            Value::Uint(3),
            Value::Double(0.25),
            Value::Text(b"title".to_vec()),
            Value::Secret(b"hunter2".to_vec()),
            Value::Bytes(vec![0, 255]),
            Value::Node(9),
            Value::Texts(vec![b"a".to_vec(), Vec::new()]),
            Value::Effects(vec![effect]),
            Value::Record {
                class: 4,
                fields: vec![Value::Closure(12)],
            },
            Value::Object { class: 2, obj: 77 },
            Value::Foreign {
                namespace: b"gnoblin.model".to_vec(),
                obj: 78,
            },
            Value::Enum { class: 5, value: 1 },
        ]);
        for message in [
            Message::Hello {
                major: MAJOR,
                minor: MINOR,
                abi_major: 1,
                abi_minor: 0,
                name: "night-tint".to_owned(),
            },
            Message::Welcome {
                minor: 0,
                ctx: 0x1234,
                api_size: 640,
                abi_minor: 0,
                hashes: [1, 2, 3],
                block: b"gap 8".to_vec(),
            },
            Message::Refused {
                reason: "no".to_owned(),
            },
            Message::Call {
                seq: 1,
                op: op::object(1, op::GET),
                args: vec![1, 2, 3],
            },
            Message::Reply {
                seq: 1,
                rc: -9,
                out: Vec::new(),
                error: "E_NO_SUCH_MEMBER: nope".to_owned(),
                failure: Failure {
                    kind: 3,
                    code: -9,
                    reason: "not_found".to_owned(),
                    target: "Client#7".to_owned(),
                    words: "no such member".to_owned(),
                },
            },
            Message::Ready {
                rc: 0,
                error: String::new(),
            },
            Message::Notify {
                op: op::LOG,
                args: vec![9],
            },
            Message::Answer {
                token: 5,
                rc: 0,
                value: value.clone(),
            },
            Message::Invoke {
                id: 3,
                kind: kind::INVOKE,
                token: 0,
                payload: Payload::Invoke {
                    member: 1,
                    args: vec![value],
                }
                .encode(),
            },
            Message::Drop { id: 3 },
            Message::Config {
                block: b"gap 4".to_vec(),
            },
            Message::Stop,
        ] {
            round_trip(message);
        }
    }

    #[test]
    fn every_payload_reads_back_as_it_was_written() {
        let payloads = [
            (kind::TIMER, Payload::None),
            (
                kind::EVENT,
                Payload::Event(Event {
                    class: 1,
                    signal: 2,
                    node: 3,
                    values: vec![Value::Int(4)],
                }),
            ),
            (
                kind::NODE,
                Payload::Node(NodeEvent {
                    kind: 1,
                    value: Some(Value::Double(2.0)),
                    ..NodeEvent::default()
                }),
            ),
            (
                kind::ANSWER,
                Payload::Answer(Answer {
                    code: -11,
                    result: Vec::new(),
                    error: b"denied".to_vec(),
                }),
            ),
            (
                kind::CLAIM,
                Payload::Claim(ClaimEvent {
                    kind: 2,
                    state: b"pressed".to_vec(),
                    numbers: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
                    time: 99,
                    ..ClaimEvent::default()
                }),
            ),
            (
                kind::EXIT,
                Payload::Exit(ProcessExit {
                    has_code: 1,
                    code: 3,
                    stderr: b"oops".to_vec(),
                    ..ProcessExit::default()
                }),
            ),
        ];
        for (kind, payload) in payloads {
            assert_eq!(Payload::decode(kind, &payload.encode()), Ok(payload));
        }
    }

    #[test]
    fn a_frame_over_the_limit_and_a_forged_count_are_refused_without_allocating() {
        let mut frames = Frames::new();
        frames.extend(&u32::try_from(MAX_FRAME + 1).unwrap_or(u32::MAX).to_le_bytes());
        assert!(frames.pop().is_err());
        // An answer whose list claims four billion items in a body of a few bytes.
        let mut w = Writer::new();
        w.u8(8).u64(5).i32(0).u8(9).u32(u32::MAX);
        assert!(Message::decode(&w.finish()).is_err());
    }

    #[test]
    fn nesting_deeper_than_the_limit_is_an_error_not_a_crash() {
        let mut value = Value::None;
        for _ in 0..=MAX_DEPTH + 1 {
            value = Value::List(vec![value]);
        }
        let mut w = Writer::new();
        w.value(&value);
        assert!(Reader::new(&w.finish()).value().is_err());
    }

    #[test]
    fn an_object_operation_names_its_namespace_and_field() {
        assert_eq!(op::split(op::object(2, op::LISTEN)), Some((2, op::LISTEN)));
        assert_eq!(op::split(op::LOG), None);
    }
}
