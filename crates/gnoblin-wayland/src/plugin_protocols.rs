//! Wayland protocols a plugin serves.
//!
//! A plugin hands the core a protocol's XML and names the interface that is its global ([`PluginHooks::serve_protocol`]). The XML is
//! read here into the wire descriptions `wayland-backend` dispatches with, once per distinct text for the life of the process (a
//! reload that serves the same XML reuses them; they are never freed, as a plugin module is never unloaded). While the plugin's
//! generation serves, the global is advertised; a client that binds it, sends a request on one of its objects or loses an object
//! reaches the plugin's [`ProtocolHandler`] on the compositor thread, inside the dispatch of the client's messages, timed like every
//! hook ([`crate::plugin_hooks::PROTOCOL_BUDGET`]).
//!
//! The plugin answers with events ([`PluginHooks::protocol_send`]) and protocol errors ([`PluginHooks::protocol_post_error`]) from
//! any thread. Each is checked against the interface when it is made (opcode, arguments, version, the client of an object argument)
//! and queued: one made inside the handler goes out when the handler returns, any other on the compositor's next turn, always in the
//! order they were made. So a plugin's mistake is an error code, never a panic of the backend.
//!
//! # What is not served
//!
//! An event that makes an object (a `new_id` in an event), and a request that makes an object of an interface the XML does not
//! declare, are refused when the protocol is served. A file descriptor in a request is lent to the handler for its call.
//!
//! # Retirement
//!
//! The retirement of the generation that serves a protocol removes its global (the hook's registration ends). The objects clients
//! already hold stay with them, inert: their requests are dropped and their destruction is only recorded. Two plugins that serve
//! one global name advertise one global: the earlier in load order's, and the later's when that one ends.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};

use quick_xml::events::{BytesStart, Event};
use wayland_backend::protocol::{AllowNull, Argument, ArgumentType, Interface, Message, MessageDesc};
use wayland_backend::server::{ClientId, GlobalHandler, GlobalId, Handle, ObjectData, ObjectId};

use crate::State;
use crate::plugin_hooks::{Entry, HookOwner, PROTOCOL_BUDGET, PluginHooks, lock};

/// What a protocol message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolEvent {
    /// A client bound the global.
    Bind,
    /// A client sent a request.
    Request,
    /// An object was destroyed.
    Destroyed,
}

/// One argument of a request, borrowed for the handler's call.
#[derive(Clone, Copy, Debug)]
pub enum InArg<'a> {
    /// `int`.
    Int(i32),
    /// `uint`.
    Uint(u32),
    /// `fixed`, as a number.
    Fixed(f64),
    /// `string`; `None` for a null string. The bytes are the client's, without the terminating zero.
    Str(Option<&'a [u8]>),
    /// `object`: its handle (zero for null or for an object of no plugin protocol), protocol id and interface.
    Object {
        /// The handle.
        handle: u64,
        /// The protocol id.
        id: u32,
        /// The interface's name.
        interface: &'a str,
    },
    /// `new_id`: the new object, as [`InArg::Object`].
    NewId {
        /// The handle.
        handle: u64,
        /// The protocol id.
        id: u32,
        /// The interface's name.
        interface: &'a str,
    },
    /// `array`.
    Array(&'a [u8]),
    /// `fd`, lent for the call.
    Fd(RawFd),
}

/// One message to a plugin's [`ProtocolHandler`].
#[derive(Clone, Copy, Debug)]
pub struct ProtocolMessage<'a> {
    /// What happened.
    pub kind: ProtocolEvent,
    /// The client, by its number.
    pub client: u64,
    /// The object's handle.
    pub object: u64,
    /// The object's interface.
    pub interface: &'a str,
    /// The object's protocol id.
    pub protocol_id: u32,
    /// The version the client bound.
    pub version: u32,
    /// The request's opcode ([`ProtocolEvent::Request`]).
    pub opcode: u32,
    /// The request's name ([`ProtocolEvent::Request`]).
    pub request: &'a str,
    /// The request's arguments ([`ProtocolEvent::Request`]).
    pub args: &'a [InArg<'a>],
}

/// What serves a plugin's protocol: told of every bind, request and destroyed object, on the compositor thread.
pub trait ProtocolHandler: Send + Sync {
    /// Handles one message.
    fn message(&self, message: &ProtocolMessage<'_>);
}

/// One argument of an event a plugin sends.
#[derive(Debug)]
pub enum OutArg {
    /// `int`.
    Int(i32),
    /// `uint`.
    Uint(u32),
    /// `fixed`.
    Fixed(f64),
    /// `string`, or a null one.
    Str(Option<Vec<u8>>),
    /// `object`: a handle, or zero for null.
    Object(u64),
    /// `array`.
    Array(Vec<u8>),
    /// `fd`: the sender's own copy, closed once sent.
    Fd(OwnedFd),
}

/// Why a protocol could not be served, or an event not sent.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    /// The XML is not a protocol the core can serve.
    #[error("{0}")]
    Unservable(String),
    /// The object is gone.
    #[error("the object {0} is gone")]
    Stale(u64),
    /// The message does not fit the interface.
    #[error("{0}")]
    Type(String),
    /// The object belongs to another plugin's protocol.
    #[error("the object {0} belongs to another plugin's protocol")]
    Refused(u64),
}

/// The wire descriptions of one protocol's XML.
struct Parsed {
    xml: String,
    interfaces: HashMap<String, &'static Interface>,
}

/// Every protocol read so far, by the hash of its text.
static PARSED: LazyLock<Mutex<HashMap<u64, Arc<Parsed>>>> = LazyLock::new(Mutex::default);

/// A protocol one generation serves.
pub(crate) struct ProtocolEntry {
    global: &'static Interface,
    version: u32,
    entry: Entry<dyn ProtocolHandler>,
}

/// An object of a plugin's protocol a client holds.
struct ObjectRecord {
    id: ObjectId,
    client: ClientId,
    interface: &'static Interface,
    version: u32,
    plugin: Arc<str>,
}

/// One message queued for a client.
enum Outgoing {
    Event {
        object: ObjectId,
        opcode: u16,
        args: Vec<Argument<ObjectId, OwnedFd>>,
    },
    Error {
        object: ObjectId,
        code: u32,
        message: CString,
    },
}

#[derive(Default)]
struct Table {
    entries: Vec<Arc<ProtocolEntry>>,
    objects: HashMap<u64, ObjectRecord>,
    handles: HashMap<ObjectId, u64>,
    /// Each client's number and how many objects it holds.
    clients: HashMap<ClientId, (u64, usize)>,
    next_object: u64,
    next_client: u64,
    outbox: Vec<Outgoing>,
    /// Whether the compositor thread is inside a protocol handler's call: a send then goes out when the handler returns.
    in_handler: bool,
}

/// The protocols plugins serve, part of [`PluginHooks`].
#[derive(Default)]
pub(crate) struct Protocols {
    table: Mutex<Table>,
}

impl Protocols {
    /// Takes out the protocol `id`, waiting for a running call of its handler. Whether there was one.
    pub(crate) fn remove(&self, id: u64) -> bool {
        let mut table = lock(&self.table);
        let Some(at) = table.entries.iter().position(|entry| entry.entry.id == id) else {
            return false;
        };
        let entry = table.entries.remove(at);
        drop(table);
        let taken = lock(&entry.entry.hook).take();
        drop(taken);
        true
    }

    /// Marks the protocols of `generation` as serving. Whether there were any.
    pub(crate) fn activate(&self, generation: u64) -> bool {
        let table = lock(&self.table);
        let mut any = false;
        for entry in table
            .entries
            .iter()
            .filter(|entry| entry.entry.generation == generation)
        {
            entry.entry.active.store(true, Ordering::Release);
            any = true;
        }
        any
    }
}

// ---- reading the XML ----------------------------------------------------------------------------------------------

#[derive(Debug)]
struct RawArg {
    kind: ArgumentType,
    interface: Option<String>,
}

#[derive(Debug)]
struct RawMessage {
    name: String,
    since: u32,
    destructor: bool,
    args: Vec<RawArg>,
}

#[derive(Debug, Default)]
struct RawInterface {
    name: String,
    version: u32,
    requests: Vec<RawMessage>,
    events: Vec<RawMessage>,
}

fn attribute(element: &BytesStart<'_>, name: &str) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|attribute| attribute.key.as_ref() == name.as_bytes())
        .map(|attribute| String::from_utf8_lossy(&attribute.value).into_owned())
}

/// Reads the interfaces of a protocol's XML.
fn read_xml(xml: &str) -> Result<Vec<RawInterface>, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut interfaces: Vec<RawInterface> = Vec::new();
    // The message being read and whether it is a request.
    let mut message: Option<(RawMessage, bool)> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|error| format!("the protocol's XML does not parse: {error}"))?;
        let (element, closes) = match &event {
            Event::Start(element) => (element, false),
            Event::Empty(element) => (element, true),
            Event::End(element) => {
                let name = element.name();
                if matches!(name.as_ref(), b"request" | b"event") {
                    close_message(&mut interfaces, &mut message);
                }
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        match element.name().as_ref() {
            b"interface" => {
                let name = attribute(element, "name").ok_or("an interface has no name")?;
                let version = attribute(element, "version")
                    .ok_or_else(|| format!("the interface {name} has no version"))?
                    .parse::<u32>()
                    .map_err(|_| format!("the version of the interface {name} is not a whole number"))?;
                interfaces.push(RawInterface {
                    name,
                    version,
                    ..RawInterface::default()
                });
            }
            kind @ (b"request" | b"event") => {
                let interface = interfaces.last().ok_or("a message is outside an interface")?;
                let name = attribute(element, "name")
                    .ok_or_else(|| format!("a message of the interface {} has no name", interface.name))?;
                let since = match attribute(element, "since") {
                    Some(since) => since
                        .parse::<u32>()
                        .map_err(|_| format!("the since of {}.{name} is not a whole number", interface.name))?,
                    None => 1,
                };
                let destructor = attribute(element, "type").as_deref() == Some("destructor");
                message = Some((
                    RawMessage {
                        name,
                        since,
                        destructor,
                        args: Vec::new(),
                    },
                    kind == b"request",
                ));
                if closes {
                    close_message(&mut interfaces, &mut message);
                }
            }
            b"arg" => {
                let Some((current, _)) = message.as_mut() else {
                    return Err("an argument is outside a request or an event".to_owned());
                };
                let kind_name =
                    attribute(element, "type").ok_or_else(|| format!("an argument of {} has no type", current.name))?;
                let nullable = if attribute(element, "allow-null").as_deref() == Some("true") {
                    AllowNull::Yes
                } else {
                    AllowNull::No
                };
                let kind = match kind_name.as_str() {
                    "int" => ArgumentType::Int,
                    "uint" => ArgumentType::Uint,
                    "fixed" => ArgumentType::Fixed,
                    "string" => ArgumentType::Str(nullable),
                    "object" => ArgumentType::Object(nullable),
                    "new_id" => ArgumentType::NewId,
                    "array" => ArgumentType::Array,
                    "fd" => ArgumentType::Fd,
                    other => {
                        return Err(format!(
                            "the argument type {other} of {} is not a Wayland type",
                            current.name
                        ));
                    }
                };
                current.args.push(RawArg {
                    kind,
                    interface: attribute(element, "interface"),
                });
            }
            _ => {}
        }
    }
    Ok(interfaces)
}

/// Ends the message being read and adds it to the last interface.
fn close_message(interfaces: &mut [RawInterface], message: &mut Option<(RawMessage, bool)>) {
    if let (Some((done, request)), Some(interface)) = (message.take(), interfaces.last_mut()) {
        if request {
            interface.requests.push(done);
        } else {
            interface.events.push(done);
        }
    }
}

/// An interface of another protocol an object argument names: only its name is compared.
fn stub(name: &str) -> &'static Interface {
    static STUBS: LazyLock<Mutex<HashMap<String, &'static Interface>>> = LazyLock::new(Mutex::default);
    let mut stubs = lock(&STUBS);
    if let Some(found) = stubs.get(name) {
        return found;
    }
    let interface: &'static Interface = Box::leak(Box::new(Interface {
        name: Box::leak(name.to_owned().into_boxed_str()),
        version: 1,
        requests: &[],
        events: &[],
        c_ptr: None,
    }));
    stubs.insert(name.to_owned(), interface);
    interface
}

/// Builds the wire descriptions of `raw`, every interface after the ones its requests make objects of.
fn describe(raw: Vec<RawInterface>) -> Result<HashMap<String, &'static Interface>, String> {
    let names: HashSet<&str> = raw.iter().map(|interface| interface.name.as_str()).collect();
    // Check what the core cannot serve first, so nothing is leaked for a refused protocol.
    for interface in &raw {
        for event in &interface.events {
            if event.args.iter().any(|arg| matches!(arg.kind, ArgumentType::NewId)) {
                return Err(format!(
                    "the event {}.{} makes an object, which a plugin's protocol cannot do",
                    interface.name, event.name
                ));
            }
        }
        for request in &interface.requests {
            for arg in request
                .args
                .iter()
                .filter(|arg| matches!(arg.kind, ArgumentType::NewId))
            {
                match arg.interface.as_deref() {
                    Some(made) if names.contains(made) => {}
                    Some(made) => {
                        return Err(format!(
                            "the request {}.{} makes an object of the interface {made}, which the XML does not declare",
                            interface.name, request.name
                        ));
                    }
                    None => {
                        return Err(format!(
                            "the request {}.{} makes an object of an interface it does not name",
                            interface.name, request.name
                        ));
                    }
                }
            }
        }
    }
    let mut built: HashMap<String, &'static Interface> = HashMap::new();
    let mut waiting = raw;
    while !waiting.is_empty() {
        let ready = waiting.iter().position(|interface| {
            interface.requests.iter().all(|request| {
                request.args.iter().all(|arg| {
                    !matches!(arg.kind, ArgumentType::NewId)
                        || arg
                            .interface
                            .as_deref()
                            .is_some_and(|made| made == interface.name || built.contains_key(made))
                })
            })
        });
        let Some(at) = ready else {
            let cycle: Vec<&str> = waiting.iter().map(|interface| interface.name.as_str()).collect();
            return Err(format!(
                "the interfaces {} make objects of each other in a cycle, which a plugin's protocol cannot do",
                cycle.join(", ")
            ));
        };
        let interface = waiting.remove(at);
        if interface.requests.iter().any(|request| {
            request.args.iter().any(|arg| {
                arg.interface.as_deref() == Some(interface.name.as_str()) && matches!(arg.kind, ArgumentType::NewId)
            })
        }) {
            return Err(format!(
                "a request of the interface {} makes an object of its own interface, which a plugin's protocol cannot do",
                interface.name
            ));
        }
        let messages = |list: &[RawMessage]| -> &'static [MessageDesc] {
            let descs: Vec<MessageDesc> = list
                .iter()
                .map(|message| {
                    let signature: Vec<ArgumentType> = message.args.iter().map(|arg| arg.kind).collect();
                    let child = message
                        .args
                        .iter()
                        .find(|arg| matches!(arg.kind, ArgumentType::NewId))
                        .and_then(|arg| arg.interface.as_deref())
                        .and_then(|made| built.get(made).copied());
                    let objects: Vec<&'static Interface> = message
                        .args
                        .iter()
                        .filter(|arg| matches!(arg.kind, ArgumentType::Object(_)))
                        .map(|arg| match arg.interface.as_deref() {
                            Some(name) => built.get(name).copied().unwrap_or_else(|| stub(name)),
                            None => &wayland_backend::protocol::ANONYMOUS_INTERFACE,
                        })
                        .collect();
                    MessageDesc {
                        name: Box::leak(message.name.clone().into_boxed_str()),
                        signature: Box::leak(signature.into_boxed_slice()),
                        since: message.since,
                        is_destructor: message.destructor,
                        child_interface: child,
                        arg_interfaces: Box::leak(objects.into_boxed_slice()),
                    }
                })
                .collect();
            Box::leak(descs.into_boxed_slice())
        };
        let requests = messages(&interface.requests);
        let events = messages(&interface.events);
        let leaked: &'static Interface = Box::leak(Box::new(Interface {
            name: Box::leak(interface.name.clone().into_boxed_str()),
            version: interface.version,
            requests,
            events,
            c_ptr: None,
        }));
        built.insert(interface.name, leaked);
    }
    Ok(built)
}

/// The wire descriptions of `xml`, read once per distinct text.
fn parsed(xml: &str) -> Result<Arc<Parsed>, String> {
    let mut hasher = DefaultHasher::new();
    xml.hash(&mut hasher);
    let key = hasher.finish();
    let mut cache = lock(&PARSED);
    if let Some(found) = cache.get(&key).filter(|found| found.xml == xml) {
        return Ok(Arc::clone(found));
    }
    let interfaces = describe(read_xml(xml)?)?;
    let parsed = Arc::new(Parsed {
        xml: xml.to_owned(),
        interfaces,
    });
    cache.insert(key, Arc::clone(&parsed));
    Ok(parsed)
}

// ---- serving --------------------------------------------------------------------------------------------------------

impl PluginHooks {
    /// Serves the protocol `xml` for `owner`, advertising its interface `global` at `version` (at most the interface's) while the
    /// generation serves. Returns the registration's id for [`PluginHooks::remove`].
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Unservable`] for XML that does not parse, has no interface `global`, or declares what a plugin's protocol
    /// cannot do (see the module's documentation).
    pub fn serve_protocol(
        &self,
        owner: &HookOwner,
        xml: &str,
        global: &str,
        version: u32,
        handler: Box<dyn ProtocolHandler>,
    ) -> Result<u64, ProtocolError> {
        let parsed = parsed(xml).map_err(ProtocolError::Unservable)?;
        let interface =
            parsed.interfaces.get(global).copied().ok_or_else(|| {
                ProtocolError::Unservable(format!("the protocol's XML has no interface named {global}"))
            })?;
        if version == 0 {
            return Err(ProtocolError::Unservable(format!(
                "the global {global} is served at version 0, and versions start at 1"
            )));
        }
        let id = self.next_id();
        let entry = Arc::new(ProtocolEntry {
            global: interface,
            version: version.min(interface.version),
            entry: Entry::new(id, owner, 0, handler, "protocol", PROTOCOL_BUDGET),
        });
        lock(&self.protocols().table).entries.push(entry);
        self.wake();
        Ok(id)
    }

    /// Queues the event `opcode` with `args` on the object `object` of a protocol a generation of `plugin` serves.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Stale`] for an object that is gone, [`ProtocolError::Refused`] for another plugin's, and
    /// [`ProtocolError::Type`] for an opcode, a version or arguments the interface does not have.
    pub fn protocol_send(
        &self,
        plugin: &str,
        object: u64,
        opcode: u32,
        args: Vec<OutArg>,
    ) -> Result<(), ProtocolError> {
        let mut table = lock(&self.protocols().table);
        let record = table.objects.get(&object).ok_or(ProtocolError::Stale(object))?;
        if &*record.plugin != plugin {
            return Err(ProtocolError::Refused(object));
        }
        let interface = record.interface;
        let desc = usize::try_from(opcode)
            .ok()
            .and_then(|at| interface.events.get(at))
            .ok_or_else(|| ProtocolError::Type(format!("the interface {} has no event {opcode}", interface.name)))?;
        let what = format!("{}.{}", interface.name, desc.name);
        if desc.since > record.version {
            return Err(ProtocolError::Type(format!(
                "{what} is since version {}, and the client bound version {}",
                desc.since, record.version
            )));
        }
        if desc.signature.len() != args.len() {
            return Err(ProtocolError::Type(format!(
                "{what} takes {} arguments, not {}",
                desc.signature.len(),
                args.len()
            )));
        }
        let mut objects = desc.arg_interfaces.iter();
        let mut wire = Vec::with_capacity(args.len());
        for (at, (kind, arg)) in desc.signature.iter().zip(args).enumerate() {
            let wrong =
                |given: &str| ProtocolError::Type(format!("argument {at} of {what} is a {kind:?}, not {given}"));
            wire.push(match (kind, arg) {
                (ArgumentType::Int, OutArg::Int(value)) => Argument::Int(value),
                (ArgumentType::Uint, OutArg::Uint(value)) => Argument::Uint(value),
                (ArgumentType::Fixed, OutArg::Fixed(value)) => Argument::Fixed(to_fixed(value)),
                (ArgumentType::Str(nullable), OutArg::Str(text)) => match text {
                    None if *nullable == AllowNull::Yes => Argument::Str(None),
                    None => return Err(wrong("a null string")),
                    Some(bytes) => Argument::Str(Some(Box::new(
                        CString::new(bytes).map_err(|_| wrong("text with a zero byte"))?,
                    ))),
                },
                (ArgumentType::Object(nullable), OutArg::Object(handle)) => {
                    let expected = objects.next().copied();
                    if handle == 0 {
                        if *nullable == AllowNull::No {
                            return Err(wrong("a null object"));
                        }
                        Argument::Object(ObjectId::null())
                    } else {
                        let given = table.objects.get(&handle).ok_or(ProtocolError::Stale(handle))?;
                        if given.client != record.client {
                            return Err(wrong("an object of another client"));
                        }
                        if let Some(expected) = expected
                            && expected.name != "<anonymous>"
                            && expected.name != given.interface.name
                        {
                            return Err(wrong(&format!("an object of the interface {}", given.interface.name)));
                        }
                        Argument::Object(given.id.clone())
                    }
                }
                (ArgumentType::Array, OutArg::Array(bytes)) => Argument::Array(Box::new(bytes)),
                (ArgumentType::Fd, OutArg::Fd(fd)) => Argument::Fd(fd),
                (_, given) => return Err(wrong(&format!("{given:?}"))),
            });
        }
        let object_id = record.id.clone();
        table.outbox.push(Outgoing::Event {
            object: object_id,
            opcode: u16::try_from(opcode)
                .map_err(|_| ProtocolError::Type(format!("the opcode {opcode} is too large")))?,
            args: wire,
        });
        let in_handler = table.in_handler;
        drop(table);
        if !in_handler {
            self.wake();
        }
        Ok(())
    }

    /// Queues the protocol error `code` with `message` on the object `object` of a protocol a generation of `plugin` serves.
    ///
    /// # Errors
    ///
    /// As [`PluginHooks::protocol_send`], and [`ProtocolError::Type`] for a message with a zero byte.
    pub fn protocol_post_error(
        &self,
        plugin: &str,
        object: u64,
        code: u32,
        message: &str,
    ) -> Result<(), ProtocolError> {
        let message =
            CString::new(message).map_err(|_| ProtocolError::Type("the error message has a zero byte".to_owned()))?;
        let mut table = lock(&self.protocols().table);
        let record = table.objects.get(&object).ok_or(ProtocolError::Stale(object))?;
        if &*record.plugin != plugin {
            return Err(ProtocolError::Refused(object));
        }
        let object = record.id.clone();
        table.outbox.push(Outgoing::Error { object, code, message });
        let in_handler = table.in_handler;
        drop(table);
        if !in_handler {
            self.wake();
        }
        Ok(())
    }

    /// Sends what the plugins queued. Compositor thread.
    pub(crate) fn drain_protocols(&self, handle: &Handle) {
        let outbox = std::mem::take(&mut lock(&self.protocols().table).outbox);
        for outgoing in outbox {
            match outgoing {
                Outgoing::Event { object, opcode, args } => {
                    // The descriptors are duplicated as the message is written, so the owned copies close after the send.
                    let raw = args.iter().map(|arg| match arg {
                        Argument::Int(value) => Argument::Int(*value),
                        Argument::Uint(value) => Argument::Uint(*value),
                        Argument::Fixed(value) => Argument::Fixed(*value),
                        Argument::Str(text) => Argument::Str(text.clone()),
                        Argument::Object(id) => Argument::Object(id.clone()),
                        Argument::NewId(id) => Argument::NewId(id.clone()),
                        Argument::Array(bytes) => Argument::Array(bytes.clone()),
                        Argument::Fd(fd) => Argument::Fd(fd.as_raw_fd()),
                    });
                    // An object that died since the event was queued takes nothing.
                    let _ = handle.send_event(Message {
                        sender_id: object,
                        opcode,
                        args: raw.collect(),
                    });
                    drop(args);
                }
                Outgoing::Error { object, code, message } => handle.post_error(object, code, message),
            }
        }
    }

    /// Advertises the globals that should be and removes the ones that should not: for each global name, the protocol of a serving
    /// generation earliest in load order. Compositor thread.
    pub(crate) fn reconcile_globals(&self, handle: &Handle, live: &mut HashMap<u64, GlobalId>) {
        let table = lock(&self.protocols().table);
        let mut chosen: HashMap<&str, &Arc<ProtocolEntry>> = HashMap::new();
        for entry in table
            .entries
            .iter()
            .filter(|entry| entry.entry.active.load(Ordering::Acquire))
        {
            let slot = chosen.entry(entry.global.name).or_insert(entry);
            if (entry.entry.rank, entry.entry.id) < (slot.entry.rank, slot.entry.id) {
                *slot = entry;
            }
        }
        let wanted: HashMap<u64, Arc<ProtocolEntry>> = chosen
            .into_values()
            .map(|entry| (entry.entry.id, Arc::clone(entry)))
            .collect();
        drop(table);
        live.retain(|id, global| {
            if wanted.contains_key(id) {
                return true;
            }
            handle.disable_global::<State>(global.clone());
            handle.remove_global::<State>(global.clone());
            false
        });
        for (id, entry) in wanted {
            if live.contains_key(&id) {
                continue;
            }
            let name = entry.global.name;
            let plugin = Arc::clone(&entry.entry.plugin);
            let global = handle.create_global::<State>(
                entry.global,
                entry.version,
                Arc::new(PluginGlobal {
                    hooks: self.clone(),
                    entry: Arc::clone(&entry),
                }),
            );
            crate::log::info!(
                area = "hooks",
                plugin = &*plugin,
                global = name,
                "the plugin {plugin} serves the global {name}"
            );
            live.insert(id, global);
        }
    }

    /// Records a new object of a plugin's protocol, returning its handle.
    fn track(
        &self,
        entry: &ProtocolEntry,
        client: ClientId,
        id: ObjectId,
        interface: &'static Interface,
        version: u32,
    ) -> (u64, u64) {
        let mut table = lock(&self.protocols().table);
        table.next_object += 1;
        let handle = table.next_object;
        let next_client = table.next_client + 1;
        let (number, count) = table.clients.entry(client.clone()).or_insert((next_client, 0));
        *count += 1;
        let number = *number;
        if number == next_client {
            table.next_client = next_client;
        }
        table.handles.insert(id.clone(), handle);
        table.objects.insert(
            handle,
            ObjectRecord {
                id,
                client,
                interface,
                version,
                plugin: Arc::clone(&entry.entry.plugin),
            },
        );
        (handle, number)
    }

    /// Forgets a destroyed object.
    fn untrack(&self, handle: u64) {
        let mut table = lock(&self.protocols().table);
        let Some(record) = table.objects.remove(&handle) else {
            return;
        };
        table.handles.remove(&record.id);
        if let Some((_, count)) = table.clients.get_mut(&record.client) {
            *count -= 1;
            if *count == 0 {
                table.clients.remove(&record.client);
            }
        }
    }

    /// The handle and the client number of a recorded object.
    fn handle_of(&self, id: &ObjectId) -> u64 {
        lock(&self.protocols().table).handles.get(id).copied().unwrap_or(0)
    }

    /// The number of a client that holds objects.
    fn client_number(&self, client: &ClientId) -> u64 {
        lock(&self.protocols().table)
            .clients
            .get(client)
            .map_or(0, |(number, _)| *number)
    }

    /// Calls the handler of `entry` with `message`, then sends what it queued.
    fn deliver(&self, handle: &Handle, entry: &ProtocolEntry, message: &ProtocolMessage<'_>) {
        lock(&self.protocols().table).in_handler = true;
        let ran = entry.entry.call(|handler| handler.message(message));
        lock(&self.protocols().table).in_handler = false;
        if ran.is_none() {
            crate::log::debug!(
                area = "hooks",
                interface = message.interface,
                "a message of a protocol whose plugin no longer serves it was dropped"
            );
        }
        self.drain_protocols(handle);
    }
}

/// A fixed-point wire value.
fn to_fixed(value: f64) -> i32 {
    // The wire's 24.8 fixed point; a value out of its range is clamped to it.
    let scaled = (value * 256.0).round();
    if scaled >= f64::from(i32::MAX) {
        i32::MAX
    } else if scaled <= f64::from(i32::MIN) {
        i32::MIN
    } else {
        scaled as i32
    }
}

/// A plugin's global.
struct PluginGlobal {
    hooks: PluginHooks,
    entry: Arc<ProtocolEntry>,
}

/// An object of a plugin's protocol.
struct PluginObject {
    hooks: PluginHooks,
    entry: Arc<ProtocolEntry>,
    handle: u64,
}

impl GlobalHandler<State> for PluginGlobal {
    fn bind(
        self: Arc<Self>,
        handle: &Handle,
        _state: &mut State,
        client: ClientId,
        _global: GlobalId,
        object: ObjectId,
    ) -> Arc<dyn ObjectData<State>> {
        let info = handle.object_info(object.clone());
        let (version, protocol_id) = info.as_ref().map_or((1, 0), |info| (info.version, info.id));
        let (object_handle, client_number) = self
            .hooks
            .track(&self.entry, client, object, self.entry.global, version);
        self.hooks.deliver(
            handle,
            &self.entry,
            &ProtocolMessage {
                kind: ProtocolEvent::Bind,
                client: client_number,
                object: object_handle,
                interface: self.entry.global.name,
                protocol_id,
                version,
                opcode: 0,
                request: "",
                args: &[],
            },
        );
        Arc::new(PluginObject {
            hooks: self.hooks.clone(),
            entry: Arc::clone(&self.entry),
            handle: object_handle,
        })
    }
}

impl ObjectData<State> for PluginObject {
    fn request(
        self: Arc<Self>,
        handle: &Handle,
        _state: &mut State,
        client: ClientId,
        message: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData<State>>> {
        let Ok(info) = handle.object_info(message.sender_id.clone()) else {
            return None;
        };
        let desc = info.interface.requests.get(usize::from(message.opcode))?;
        // The new object a request makes is recorded before the plugin hears of it, so it may send events on it at once.
        let mut child: Option<Arc<dyn ObjectData<State>>> = None;
        let mut names: Vec<(u64, u32, &'static str)> = Vec::with_capacity(message.args.len());
        for arg in &message.args {
            match arg {
                Argument::NewId(id) => {
                    let made = handle.object_info(id.clone());
                    let (interface, version, protocol_id) = made.as_ref().map_or(
                        (
                            desc.child_interface
                                .unwrap_or(&wayland_backend::protocol::ANONYMOUS_INTERFACE),
                            info.version,
                            0,
                        ),
                        |made| (made.interface, made.version, made.id),
                    );
                    let (object_handle, _) =
                        self.hooks
                            .track(&self.entry, client.clone(), id.clone(), interface, version);
                    child = Some(Arc::new(PluginObject {
                        hooks: self.hooks.clone(),
                        entry: Arc::clone(&self.entry),
                        handle: object_handle,
                    }));
                    names.push((object_handle, protocol_id, interface.name));
                }
                Argument::Object(id) => {
                    if id.is_null() {
                        names.push((0, 0, ""));
                    } else {
                        let found = handle.object_info(id.clone());
                        let (protocol_id, interface) = found.map_or((0, ""), |found| (found.id, found.interface.name));
                        names.push((self.hooks.handle_of(id), protocol_id, interface));
                    }
                }
                _ => names.push((0, 0, "")),
            }
        }
        let args: Vec<InArg<'_>> = message
            .args
            .iter()
            .zip(&names)
            .map(|(arg, &(object_handle, id, interface))| match arg {
                Argument::Int(value) => InArg::Int(*value),
                Argument::Uint(value) => InArg::Uint(*value),
                Argument::Fixed(value) => InArg::Fixed(f64::from(*value) / 256.0),
                Argument::Str(text) => InArg::Str(text.as_deref().map(|text| text.as_bytes())),
                Argument::Object(_) => InArg::Object {
                    handle: object_handle,
                    id,
                    interface,
                },
                Argument::NewId(_) => InArg::NewId {
                    handle: object_handle,
                    id,
                    interface,
                },
                Argument::Array(bytes) => InArg::Array(bytes),
                Argument::Fd(fd) => InArg::Fd(fd.as_raw_fd()),
            })
            .collect();
        let client_number = self.hooks.client_number(&client);
        self.hooks.deliver(
            handle,
            &self.entry,
            &ProtocolMessage {
                kind: ProtocolEvent::Request,
                client: client_number,
                object: self.handle,
                interface: info.interface.name,
                protocol_id: info.id,
                version: info.version,
                opcode: u32::from(message.opcode),
                request: desc.name,
                args: &args,
            },
        );
        child
    }

    fn destroyed(self: Arc<Self>, handle: &Handle, _state: &mut State, client: ClientId, object: ObjectId) {
        let client_number = self.hooks.client_number(&client);
        let interface = lock(&self.hooks.protocols().table)
            .objects
            .get(&self.handle)
            .map_or("", |record| record.interface.name);
        self.hooks.deliver(
            handle,
            &self.entry,
            &ProtocolMessage {
                kind: ProtocolEvent::Destroyed,
                client: client_number,
                object: self.handle,
                interface,
                protocol_id: object.protocol_id(),
                version: 0,
                opcode: 0,
                request: "",
                args: &[],
            },
        );
        self.hooks.untrack(self.handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNTER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<protocol name="test_counter">
  <interface name="test_counter_manager_v1" version="2">
    <request name="destroy" type="destructor"/>
    <request name="get_counter">
      <arg name="id" type="new_id" interface="test_counter_v1"/>
      <arg name="start" type="int"/>
    </request>
  </interface>
  <interface name="test_counter_v1" version="2">
    <request name="add">
      <arg name="amount" type="int"/>
      <arg name="label" type="string" allow-null="true"/>
    </request>
    <request name="attach" since="2">
      <arg name="surface" type="object" interface="wl_surface"/>
    </request>
    <request name="destroy" type="destructor"/>
    <event name="total">
      <arg name="value" type="int"/>
    </event>
  </interface>
</protocol>
"#;

    #[test]
    fn a_protocol_is_read_into_wire_descriptions_that_link_the_interfaces_it_makes() {
        let parsed = parsed(COUNTER).expect("the counter protocol is servable");
        let manager = parsed.interfaces["test_counter_manager_v1"];
        let counter = parsed.interfaces["test_counter_v1"];
        assert_eq!(manager.version, 2);
        assert_eq!(manager.requests.len(), 2);
        assert!(manager.requests[0].is_destructor);
        let get = &manager.requests[1];
        assert_eq!(get.name, "get_counter");
        assert!(std::ptr::eq(get.child_interface.expect("it makes a counter"), counter));
        assert!(matches!(get.signature, [ArgumentType::NewId, ArgumentType::Int]));
        let attach = &counter.requests[1];
        assert_eq!(attach.since, 2);
        assert_eq!(attach.arg_interfaces[0].name, "wl_surface");
        assert!(matches!(
            counter.requests[0].signature[1],
            ArgumentType::Str(AllowNull::Yes)
        ));
        assert_eq!(counter.events[0].name, "total");
        let again = parsed_again();
        assert!(
            std::ptr::eq(again.interfaces["test_counter_v1"], counter),
            "the same text is read once"
        );
    }

    fn parsed_again() -> Arc<Parsed> {
        parsed(COUNTER).expect("servable")
    }

    #[test]
    fn what_a_plugins_protocol_cannot_do_is_refused_with_its_reason() {
        let event_makes = r#"<protocol name="x"><interface name="a" version="1"><event name="made"><arg name="id" type="new_id" interface="a"/></event></interface></protocol>"#;
        assert!(
            parsed(event_makes)
                .err()
                .expect("refused")
                .contains("the event a.made makes an object")
        );
        let foreign = r#"<protocol name="x"><interface name="a" version="1"><request name="get"><arg name="id" type="new_id" interface="wl_surface"/></request></interface></protocol>"#;
        assert!(
            parsed(foreign)
                .err()
                .expect("refused")
                .contains("which the XML does not declare")
        );
        let untyped = r#"<protocol name="x"><interface name="a" version="1"><request name="bind"><arg name="id" type="new_id"/></request></interface></protocol>"#;
        assert!(parsed(untyped).err().expect("refused").contains("does not name"));
        let cycle = r#"<protocol name="x"><interface name="a" version="1"><request name="b"><arg name="id" type="new_id" interface="b"/></request></interface><interface name="b" version="1"><request name="a"><arg name="id" type="new_id" interface="a"/></request></interface></protocol>"#;
        assert!(parsed(cycle).err().expect("refused").contains("cycle"));
        let broken = "<protocol><interface name=\"a\"";
        assert!(parsed(broken).is_err());
        let no_version = r#"<protocol name="x"><interface name="a"></interface></protocol>"#;
        assert!(parsed(no_version).err().expect("refused").contains("has no version"));
    }

    struct Quiet;
    impl ProtocolHandler for Quiet {
        fn message(&self, _: &ProtocolMessage<'_>) {}
    }

    #[test]
    fn serving_names_a_missing_global_and_a_send_on_an_unknown_object_is_stale() {
        let hooks = PluginHooks::new();
        let owner = HookOwner {
            generation: 1,
            plugin: "counter".to_owned(),
            rank: 0,
            active: true,
        };
        let missing = hooks.serve_protocol(&owner, COUNTER, "nope_v1", 1, Box::new(Quiet));
        assert_eq!(
            missing,
            Err(ProtocolError::Unservable(
                "the protocol's XML has no interface named nope_v1".to_owned()
            ))
        );
        let id = hooks
            .serve_protocol(&owner, COUNTER, "test_counter_manager_v1", 9, Box::new(Quiet))
            .expect("served");
        assert_eq!(
            lock(&hooks.protocols().table).entries[0].version,
            2,
            "a version above the interface's is the interface's"
        );
        assert_eq!(
            hooks.protocol_send("counter", 42, 0, vec![OutArg::Int(1)]),
            Err(ProtocolError::Stale(42))
        );
        hooks.remove(id);
        assert!(lock(&hooks.protocols().table).entries.is_empty());
        assert_eq!(to_fixed(1.5), 384);
        assert_eq!(to_fixed(1e12), i32::MAX);
    }
}
