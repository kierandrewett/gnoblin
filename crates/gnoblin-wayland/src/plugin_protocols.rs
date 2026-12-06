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
//! # Objects an event makes
//!
//! An event may make an object (a `new_id` in an event, as `wl_data_device.data_offer` does). The plugin asks for the object first
//! ([`PluginHooks::protocol_create`]): it gets a handle at once, for the client and version of the object it is made from, and the
//! object exists on the wire once an event names it as its `new_id` ([`OutArg::NewId`]); the compositor thread creates it right
//! before writing that event. Until an event names it, no event may be sent on it or name it.
//!
//! # Objects of the compositor's own protocols
//!
//! An argument whose interface is `wl_surface`, `xdg_toplevel`, `wl_output` or `wl_seat` ([`NODE_INTERFACES`]) crosses as the tree
//! node the object is: a request gives the handler [`InArg::Node`] (the window's node for its surface, a sub-surface of it or its
//! toplevel, the screen node of an output, the seat node), and an event takes [`OutArg::Node`], which the compositor thread turns into
//! the receiving client's own object of that node when it writes the event. A node the client has no such object for (another
//! client's window, an output it did not bind) drops the event with a warning naming the plugin and the argument.
//!
//! # The end of a protocol
//!
//! The end of the registration that serves a protocol (its generation retired: a reload, the plugin switched off or stopped) removes
//! its global, and on the compositor's next turn every object of the protocol that clients still hold is ended: an object whose
//! interface has a destructor event without arguments is sent it, which destroys it on both sides, and a client that holds any other
//! object of the protocol is disconnected with the protocol error `wl_display.error` `implementation`, whose message names the plugin
//! and the interface. The destructor events go out before the errors. Until that turn the objects' requests are dropped. Objects made
//! for an event that never went out are forgotten. Two plugins that serve one global name advertise one global: the earlier in load
//! order's, and the later's when that one ends.
//!
//! # What is not served
//!
//! A `new_id` that names no interface or one the XML does not declare, a request that makes an object of its own interface and
//! requests whose objects make each other in a cycle are refused when the protocol is served. A file descriptor in a request is lent
//! to the handler for its call.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use gnoblin_types::NodeId;
use quick_xml::events::{BytesStart, Event};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use wayland_backend::protocol::{AllowNull, Argument, ArgumentType, Interface, Message, MessageDesc};
use wayland_backend::server::{ClientData, ClientId, GlobalHandler, GlobalId, Handle, ObjectData, ObjectId};

use crate::State;
use crate::plugin_hooks::{Entry, HookOwner, PROTOCOL_BUDGET, PluginHooks, lock};

/// The interfaces of the compositor's own protocols whose objects a plugin's protocol names by their tree node.
pub const NODE_INTERFACES: [&str; 4] = ["wl_surface", "xdg_toplevel", "wl_output", "wl_seat"];

/// `wl_display.error` `implementation`: the code of the error that ends a client holding an object of a protocol that ended.
const DISPLAY_ERROR_IMPLEMENTATION: u32 = 3;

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
    /// `object` of one of [`NODE_INTERFACES`]: the tree node the object is (zero for null or an object that is no node), its protocol
    /// id and interface.
    Node {
        /// The node id.
        node: u64,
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
    /// `object` of one of [`NODE_INTERFACES`]: the tree node whose object of the receiving client is sent, or zero for null.
    Node(u64),
    /// `new_id`: an object [`PluginHooks::protocol_create`] made, which this event creates.
    NewId(u64),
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
    /// The protocol's interfaces, which [`PluginHooks::protocol_create`] makes objects of.
    parsed: Arc<Parsed>,
    /// Set, under the table's lock, when the registration ended: an object recorded after that is ended at once.
    ended: AtomicBool,
    entry: Entry<dyn ProtocolHandler>,
}

/// Where an object of a plugin's protocol stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Life {
    /// Made for an event that has not named it yet: no wire object.
    Made,
    /// Named as the `new_id` of a queued event, which creates the wire object when it is written.
    Announced,
    /// On the wire.
    Live,
}

/// An object of a plugin's protocol a client holds.
struct ObjectRecord {
    /// The wire object; null until the event that makes it is written.
    id: ObjectId,
    client: ClientId,
    interface: &'static Interface,
    version: u32,
    entry: Arc<ProtocolEntry>,
    life: Life,
}

/// One argument of a queued event, made a wire argument when the event is written.
enum Pending {
    /// A value, or a null object.
    Wire(Argument<ObjectId, OwnedFd>),
    /// An object of the plugin's protocols, by its handle.
    Object(u64),
    /// The object the event makes, by its handle.
    NewObject(u64),
    /// The receiving client's object of `interface` that the tree node `node` is.
    Node { node: u64, interface: &'static str },
}

/// One message queued for a client, its objects named by handle.
enum Outgoing {
    Event {
        object: u64,
        opcode: u16,
        args: Vec<Pending>,
    },
    Error {
        object: u64,
        code: u32,
        message: CString,
    },
    /// The objects of a protocol whose registration ended.
    End {
        plugin: Arc<str>,
        objects: Vec<u64>,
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

impl Table {
    /// Records an object of `entry`'s protocol, returning its handle and its client's number. An object of a registration that ended
    /// is ended at once (its end is queued).
    fn record(
        &mut self,
        entry: &Arc<ProtocolEntry>,
        client: ClientId,
        id: ObjectId,
        interface: &'static Interface,
        version: u32,
        life: Life,
    ) -> (u64, u64) {
        self.next_object += 1;
        let handle = self.next_object;
        let next_client = self.next_client + 1;
        let (number, count) = self.clients.entry(client.clone()).or_insert((next_client, 0));
        *count += 1;
        let number = *number;
        if number == next_client {
            self.next_client = next_client;
        }
        if !id.is_null() {
            self.handles.insert(id.clone(), handle);
        }
        self.objects.insert(
            handle,
            ObjectRecord {
                id,
                client,
                interface,
                version,
                entry: Arc::clone(entry),
                life,
            },
        );
        if entry.ended.load(Ordering::Acquire) && life == Life::Live {
            self.outbox.push(Outgoing::End {
                plugin: Arc::clone(&entry.entry.plugin),
                objects: vec![handle],
            });
        }
        (handle, number)
    }

    /// Forgets an object.
    fn forget(&mut self, handle: u64) {
        let Some(record) = self.objects.remove(&handle) else {
            return;
        };
        if !record.id.is_null() {
            self.handles.remove(&record.id);
        }
        if let Some((_, count)) = self.clients.get_mut(&record.client) {
            *count -= 1;
            if *count == 0 {
                self.clients.remove(&record.client);
            }
        }
    }

    /// The record of `object`, an object of a protocol of `plugin`.
    fn owned(&self, plugin: &str, object: u64) -> Result<&ObjectRecord, ProtocolError> {
        let record = self.objects.get(&object).ok_or(ProtocolError::Stale(object))?;
        if &*record.entry.entry.plugin != plugin {
            return Err(ProtocolError::Refused(object));
        }
        Ok(record)
    }
}

/// The protocols plugins serve, part of [`PluginHooks`].
#[derive(Default)]
pub(crate) struct Protocols {
    table: Mutex<Table>,
}

impl Protocols {
    /// Takes out the protocol `id`, waiting for a running call of its handler, and queues the end of its objects (see the module's
    /// documentation). Whether there was one.
    pub(crate) fn remove(&self, id: u64) -> bool {
        let mut table = lock(&self.table);
        let Some(at) = table.entries.iter().position(|entry| entry.entry.id == id) else {
            return false;
        };
        let entry = table.entries.remove(at);
        entry.ended.store(true, Ordering::Release);
        let mut mine: Vec<(u64, Life)> = table
            .objects
            .iter()
            .filter(|(_, record)| record.entry.entry.id == id)
            .map(|(handle, record)| (*handle, record.life))
            .collect();
        mine.sort_unstable_by_key(|(handle, _)| *handle);
        let mut ended = Vec::with_capacity(mine.len());
        for (handle, life) in mine {
            if life == Life::Made {
                table.forget(handle);
            } else {
                ended.push(handle);
            }
        }
        if !ended.is_empty() {
            table.outbox.push(Outgoing::End {
                plugin: Arc::clone(&entry.entry.plugin),
                objects: ended,
            });
        }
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

/// Builds the wire descriptions of `raw`, every interface after the ones its requests make objects of. An event that makes an object
/// names its interface by a stub when that interface is not built yet: the backend only compares the name of an object an event
/// makes, which the server created itself, so events may make objects in any order, of their own interface too.
fn describe(raw: Vec<RawInterface>) -> Result<HashMap<String, &'static Interface>, String> {
    let names: HashSet<&str> = raw.iter().map(|interface| interface.name.as_str()).collect();
    // Check what the core cannot serve first, so nothing is leaked for a refused protocol.
    for interface in &raw {
        for (message, kind) in interface
            .requests
            .iter()
            .map(|request| (request, "request"))
            .chain(interface.events.iter().map(|event| (event, "event")))
        {
            for arg in message
                .args
                .iter()
                .filter(|arg| matches!(arg.kind, ArgumentType::NewId))
            {
                match arg.interface.as_deref() {
                    Some(made) if names.contains(made) => {}
                    Some(made) => {
                        return Err(format!(
                            "the {kind} {}.{} makes an object of the interface {made}, which the XML does not declare",
                            interface.name, message.name
                        ));
                    }
                    None => {
                        return Err(format!(
                            "the {kind} {}.{} makes an object of an interface it does not name",
                            interface.name, message.name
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
        let messages = |list: &[RawMessage], events: bool| -> &'static [MessageDesc] {
            let descs: Vec<MessageDesc> = list
                .iter()
                .map(|message| {
                    let signature: Vec<ArgumentType> = message.args.iter().map(|arg| arg.kind).collect();
                    let child = message
                        .args
                        .iter()
                        .find(|arg| matches!(arg.kind, ArgumentType::NewId))
                        .and_then(|arg| arg.interface.as_deref())
                        .and_then(|made| match built.get(made).copied() {
                            Some(made) => Some(made),
                            None if events => Some(stub(made)),
                            None => None,
                        });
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
        let requests = messages(&interface.requests, false);
        let events = messages(&interface.events, true);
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

/// The first destructor event of `interface` that takes no arguments: what ends an object of a protocol that ended.
fn destructor_event(interface: &Interface) -> Option<u16> {
    let at = interface
        .events
        .iter()
        .position(|event| event.is_destructor && event.signature.is_empty())?;
    u16::try_from(at).ok()
}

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
            parsed,
            ended: AtomicBool::new(false),
            entry: Entry::new(id, owner, 0, handler, "protocol", PROTOCOL_BUDGET),
        });
        lock(&self.protocols().table).entries.push(entry);
        self.wake();
        Ok(id)
    }

    /// Makes an object of the interface `interface` of the protocol of `parent`, an object of a protocol a generation of `plugin`
    /// serves, for `parent`'s client at `parent`'s version, to be sent as the `new_id` of an event ([`OutArg::NewId`]). Returns its
    /// handle.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Stale`] for a `parent` that is gone or whose protocol ended, [`ProtocolError::Refused`] for another plugin's,
    /// [`ProtocolError::Type`] for an interface the protocol's XML does not declare.
    pub fn protocol_create(&self, plugin: &str, parent: u64, interface: &str) -> Result<u64, ProtocolError> {
        let mut table = lock(&self.protocols().table);
        let record = table.owned(plugin, parent)?;
        if record.entry.ended.load(Ordering::Acquire) {
            return Err(ProtocolError::Stale(parent));
        }
        let made = record.entry.parsed.interfaces.get(interface).copied().ok_or_else(|| {
            ProtocolError::Type(format!(
                "the protocol of the object {parent} ({}) has no interface named {interface}",
                record.interface.name
            ))
        })?;
        let (client, version, entry) = (record.client.clone(), record.version, Arc::clone(&record.entry));
        let (handle, _) = table.record(&entry, client, ObjectId::null(), made, version, Life::Made);
        Ok(handle)
    }

    /// Queues the event `opcode` with `args` on the object `object` of a protocol a generation of `plugin` serves.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Stale`] for an object that is gone, [`ProtocolError::Refused`] for another plugin's, and
    /// [`ProtocolError::Type`] for an opcode, a version or arguments the interface does not have, or an object made for an event
    /// that no event has named yet.
    pub fn protocol_send(
        &self,
        plugin: &str,
        object: u64,
        opcode: u32,
        args: Vec<OutArg>,
    ) -> Result<(), ProtocolError> {
        let mut table = lock(&self.protocols().table);
        let record = table.owned(plugin, object)?;
        if record.life == Life::Made {
            return Err(ProtocolError::Type(format!(
                "the object {object} is not sent yet: name it as the new_id of an event first"
            )));
        }
        let (interface, version, client) = (record.interface, record.version, record.client.clone());
        let desc = usize::try_from(opcode)
            .ok()
            .and_then(|at| interface.events.get(at))
            .ok_or_else(|| ProtocolError::Type(format!("the interface {} has no event {opcode}", interface.name)))?;
        let opcode =
            u16::try_from(opcode).map_err(|_| ProtocolError::Type(format!("the opcode {opcode} is too large")))?;
        let what = format!("{}.{}", interface.name, desc.name);
        if desc.since > version {
            return Err(ProtocolError::Type(format!(
                "{what} is since version {}, and the client bound version {version}",
                desc.since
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
        let mut announced: Vec<u64> = Vec::new();
        let mut pending = Vec::with_capacity(args.len());
        for (at, (kind, arg)) in desc.signature.iter().zip(args).enumerate() {
            let wrong =
                |given: &str| ProtocolError::Type(format!("argument {at} of {what} is a {kind:?}, not {given}"));
            let null = |nullable: AllowNull| {
                if nullable == AllowNull::Yes {
                    Ok(Pending::Wire(Argument::Object(ObjectId::null())))
                } else {
                    Err(wrong("a null object"))
                }
            };
            pending.push(match (kind, arg) {
                (ArgumentType::Int, OutArg::Int(value)) => Pending::Wire(Argument::Int(value)),
                (ArgumentType::Uint, OutArg::Uint(value)) => Pending::Wire(Argument::Uint(value)),
                (ArgumentType::Fixed, OutArg::Fixed(value)) => Pending::Wire(Argument::Fixed(to_fixed(value))),
                (ArgumentType::Str(nullable), OutArg::Str(text)) => match text {
                    None if *nullable == AllowNull::Yes => Pending::Wire(Argument::Str(None)),
                    None => return Err(wrong("a null string")),
                    Some(bytes) => Pending::Wire(Argument::Str(Some(Box::new(
                        CString::new(bytes).map_err(|_| wrong("text with a zero byte"))?,
                    )))),
                },
                (ArgumentType::Object(nullable), OutArg::Object(handle)) => {
                    let expected = objects.next().copied();
                    if expected.is_some_and(|expected| NODE_INTERFACES.contains(&expected.name)) {
                        return Err(wrong(
                            "an object handle: an argument of a compositor's object takes a node",
                        ));
                    }
                    if handle == 0 {
                        null(*nullable)?
                    } else {
                        let given = table.objects.get(&handle).ok_or(ProtocolError::Stale(handle))?;
                        if given.client != client {
                            return Err(wrong("an object of another client"));
                        }
                        if given.life == Life::Made {
                            return Err(wrong("an object that is not sent yet"));
                        }
                        if let Some(expected) = expected
                            && expected.name != "<anonymous>"
                            && expected.name != given.interface.name
                        {
                            return Err(wrong(&format!("an object of the interface {}", given.interface.name)));
                        }
                        Pending::Object(handle)
                    }
                }
                (ArgumentType::Object(nullable), OutArg::Node(node)) => {
                    let Some(name) = objects
                        .next()
                        .map(|expected| expected.name)
                        .filter(|name| NODE_INTERFACES.contains(name))
                    else {
                        return Err(wrong(
                            "a node, which only an argument of wl_surface, xdg_toplevel, wl_output or wl_seat takes",
                        ));
                    };
                    if node == 0 {
                        null(*nullable)?
                    } else {
                        Pending::Node { node, interface: name }
                    }
                }
                (ArgumentType::NewId, OutArg::NewId(handle)) => {
                    let given = table.owned(plugin, handle)?;
                    if given.client != client {
                        return Err(wrong("a new object of another client"));
                    }
                    if given.life != Life::Made || announced.contains(&handle) {
                        return Err(wrong("an object that was already sent"));
                    }
                    let made = desc.child_interface.map_or("", |made| made.name);
                    if made != given.interface.name {
                        return Err(wrong(&format!(
                            "a new object of the interface {}, where the event makes one of {made}",
                            given.interface.name
                        )));
                    }
                    announced.push(handle);
                    Pending::NewObject(handle)
                }
                (ArgumentType::Array, OutArg::Array(bytes)) => Pending::Wire(Argument::Array(Box::new(bytes))),
                (ArgumentType::Fd, OutArg::Fd(fd)) => Pending::Wire(Argument::Fd(fd)),
                (_, given) => return Err(wrong(&format!("{given:?}"))),
            });
        }
        for handle in announced {
            if let Some(record) = table.objects.get_mut(&handle) {
                record.life = Life::Announced;
            }
        }
        table.outbox.push(Outgoing::Event {
            object,
            opcode,
            args: pending,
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
        if table.owned(plugin, object)?.life == Life::Made {
            return Err(ProtocolError::Type(format!(
                "the object {object} is not sent yet: name it as the new_id of an event first"
            )));
        }
        table.outbox.push(Outgoing::Error { object, code, message });
        let in_handler = table.in_handler;
        drop(table);
        if !in_handler {
            self.wake();
        }
        Ok(())
    }

    /// Sends what the plugins queued, in order. Compositor thread.
    pub(crate) fn drain_protocols(&self, handle: &Handle, state: &State) {
        let outbox = std::mem::take(&mut lock(&self.protocols().table).outbox);
        for outgoing in outbox {
            match outgoing {
                Outgoing::Event { object, opcode, args } => self.write_event(handle, state, object, opcode, args),
                Outgoing::Error { object, code, message } => {
                    let id = lock(&self.protocols().table)
                        .objects
                        .get(&object)
                        .map(|record| record.id.clone())
                        .filter(|id| !id.is_null());
                    if let Some(id) = id {
                        handle.post_error(id, code, message);
                    }
                }
                Outgoing::End { plugin, objects } => self.end_objects(handle, &plugin, &objects),
            }
        }
    }

    /// Writes one queued event: its objects named by handle become the wire's, the nodes the receiving client's objects, and the
    /// objects it makes are created. An event whose object died since it was queued, or that names a node the client has no
    /// object for, is not written.
    fn write_event(&self, handle: &Handle, state: &State, object: u64, opcode: u16, args: Vec<Pending>) {
        let found = lock(&self.protocols().table)
            .objects
            .get(&object)
            .filter(|record| !record.id.is_null())
            .map(|record| {
                (
                    record.id.clone(),
                    record.client.clone(),
                    record.interface,
                    Arc::clone(&record.entry),
                )
            });
        let Some((sender, client, interface, entry)) = found else {
            return;
        };
        let plugin = &*entry.entry.plugin;
        let event = interface.events.get(usize::from(opcode)).map_or("", |desc| desc.name);
        // Everything but the objects the event makes first, so an event that is dropped makes nothing.
        let mut ready: Vec<Result<Argument<ObjectId, OwnedFd>, u64>> = Vec::with_capacity(args.len());
        for (at, arg) in args.into_iter().enumerate() {
            ready.push(match arg {
                Pending::Wire(arg) => Ok(arg),
                Pending::NewObject(made) => Err(made),
                Pending::Object(named) => {
                    let id = lock(&self.protocols().table)
                        .objects
                        .get(&named)
                        .map(|record| record.id.clone())
                        .filter(|id| !id.is_null());
                    let Some(id) = id else {
                        crate::log::debug!(
                            area = "hooks",
                            plugin,
                            "the event {}.{event} of the plugin {plugin} names the object {named}, which is gone; it was not sent",
                            interface.name
                        );
                        return;
                    };
                    Ok(Argument::Object(id))
                }
                Pending::Node { node, interface: wanted } => {
                    let Some(id) = state.plugin_object_of(&sender, node, wanted) else {
                        crate::log::warn!(
                            area = "hooks",
                            plugin,
                            node,
                            "the event {}.{event} of the plugin {plugin} names the node {node} as its argument {at}, and its \
                             client has no {wanted} of that node; the event was not sent",
                            interface.name
                        );
                        return;
                    };
                    Ok(Argument::Object(id))
                }
            });
        }
        let mut wire = Vec::with_capacity(ready.len());
        for arg in ready {
            match arg {
                Ok(arg) => wire.push(arg),
                Err(made) => {
                    let Some(id) = self.create_object(handle, &client, made) else {
                        return;
                    };
                    wire.push(Argument::NewId(id));
                }
            }
        }
        // The descriptors are duplicated as the message is written, so the owned copies close after the send.
        let raw = wire.iter().map(|arg| match arg {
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
            sender_id: sender,
            opcode,
            args: raw.collect(),
        });
        drop(wire);
    }

    /// Creates the wire object of the announced object `made` for `client`. `None` when the client is gone (the object is forgotten).
    fn create_object(&self, handle: &Handle, client: &ClientId, made: u64) -> Option<ObjectId> {
        let found = lock(&self.protocols().table)
            .objects
            .get(&made)
            .map(|record| (record.interface, record.version, Arc::clone(&record.entry)));
        let (interface, version, entry) = found?;
        let data = Arc::new(PluginObject {
            hooks: self.clone(),
            entry,
            handle: made,
        });
        let created = handle.create_object::<State>(client.clone(), interface, version, data);
        let mut table = lock(&self.protocols().table);
        let Ok(id) = created else {
            table.forget(made);
            return None;
        };
        let record = table.objects.get_mut(&made)?;
        record.id = id.clone();
        record.life = Life::Live;
        table.handles.insert(id.clone(), made);
        Some(id)
    }

    /// Ends the objects of a protocol whose registration ended: a destructor event without arguments where the interface has one,
    /// then the protocol error that disconnects each client still holding another object of it.
    fn end_objects(&self, handle: &Handle, plugin: &str, objects: &[u64]) {
        let mut disconnected: Vec<(ClientId, ObjectId, &'static str)> = Vec::new();
        for object in objects {
            let found = lock(&self.protocols().table)
                .objects
                .get(object)
                .filter(|record| !record.id.is_null())
                .map(|record| (record.id.clone(), record.client.clone(), record.interface));
            let Some((id, client, interface)) = found else {
                continue;
            };
            match destructor_event(interface) {
                Some(opcode) => {
                    let _ = handle.send_event(Message {
                        sender_id: id,
                        opcode,
                        args: std::iter::empty().collect(),
                    });
                }
                None => {
                    if !disconnected.iter().any(|(held, _, _)| *held == client) {
                        disconnected.push((client, id, interface.name));
                    }
                }
            }
        }
        for (_, object, interface) in disconnected {
            crate::log::info!(
                area = "hooks",
                plugin,
                interface,
                "a client is disconnected: it holds an object of {interface}, which the plugin {plugin} no longer serves and which \
                 has no destructor event to end it with"
            );
            // `wl_display.error` names the object it is about: the one the client held. The backend keeps no `wl_display` in a
            // client's object map, so the error cannot be posted on the display itself.
            let message = CString::new(format!(
                "the plugin {plugin} that served {interface} stopped, and {interface} has no destructor event to end the object with"
            ))
            .unwrap_or_default();
            handle.post_error(object, DISPLAY_ERROR_IMPLEMENTATION, message);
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

    /// Records an object a client made of a plugin's protocol, returning its handle and the client's number.
    fn track(
        &self,
        entry: &Arc<ProtocolEntry>,
        client: ClientId,
        id: ObjectId,
        interface: &'static Interface,
        version: u32,
    ) -> (u64, u64) {
        lock(&self.protocols().table).record(entry, client, id, interface, version, Life::Live)
    }

    /// The handle of a recorded object, zero for one that is not.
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
    fn deliver(&self, handle: &Handle, state: &State, entry: &ProtocolEntry, message: &ProtocolMessage<'_>) {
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
        self.drain_protocols(handle, state);
    }
}

impl State {
    /// The tree node the compositor's object `id` is, for a plugin's protocol: the window's node for a window's `wl_surface` (or a
    /// sub-surface of it) or `xdg_toplevel`, the screen node of a `wl_output`, the seat node of a `wl_seat`. Zero for an object that
    /// is no node (a surface of no window, a popup's, an output not laid out yet).
    fn plugin_node_of(&self, id: &ObjectId) -> u64 {
        let display = &self.display_handle;
        let window_node =
            |window: Option<gnoblin_types::WindowId>| window.and_then(|window| self.composer.window_node(window));
        let node = match id.interface().name {
            "wl_surface" => WlSurface::from_id(display, id.clone()).ok().and_then(|surface| {
                let mut root = surface;
                while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                    root = parent;
                }
                window_node(
                    self.windows
                        .iter()
                        .find(|(_, entry)| entry.surface.wl_surface().as_ref() == Some(&root))
                        .map(|(window, _)| *window),
                )
            }),
            "xdg_toplevel" => XdgToplevel::from_id(display, id.clone()).ok().and_then(|toplevel| {
                window_node(
                    self.windows
                        .iter()
                        .find(|(_, entry)| {
                            entry
                                .surface
                                .toplevel()
                                .is_some_and(|surface| surface.xdg_toplevel() == &toplevel)
                        })
                        .map(|(window, _)| *window),
                )
            }),
            "wl_output" => WlOutput::from_id(display, id.clone())
                .ok()
                .and_then(|resource| Output::from_resource(&resource))
                .and_then(|output| self.outputs.iter().find(|entry| entry.output == output))
                .and_then(|entry| self.composer.screen_node(entry.backend)),
            "wl_seat" => self.seat_node,
            _ => None,
        };
        node.map_or(0, NodeId::get)
    }

    /// The object of `interface` (one of [`NODE_INTERFACES`]) that the tree node `node` is, of the client that holds `holder`: the
    /// window's surface or toplevel when the window is the client's, the client's `wl_output` of the screen, its `wl_seat`. `None`
    /// when the client has none.
    fn plugin_object_of(&self, holder: &ObjectId, node: u64, interface: &str) -> Option<ObjectId> {
        let client = self.display_handle.get_client(holder.clone()).ok()?;
        let node = NodeId::new(node);
        let mine = |id: ObjectId| id.same_client_as(holder).then_some(id);
        match interface {
            "wl_surface" => {
                let window = self.composer.window_of_node(node)?;
                mine(self.surface_of(window)?.id())
            }
            "xdg_toplevel" => {
                let window = self.composer.window_of_node(node)?;
                mine(self.toplevel_of(window)?.xdg_toplevel().id())
            }
            "wl_output" => {
                let entry = self
                    .outputs
                    .iter()
                    .find(|entry| self.composer.screen_node(entry.backend) == Some(node))?;
                entry.output.client_outputs(&client).next().map(|output| output.id())
            }
            "wl_seat" => {
                if self.seat_node != Some(node) {
                    return None;
                }
                self.seat.client_seats(&client).first().map(|seat| seat.id())
            }
            _ => None,
        }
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
    /// A plugin's global is decided by its interface name like every other global, by the connection's role
    /// ([`gnoblin_wayland_api::access::Access::allows_interface`]): a sandbox does not see it. A connection that did not come through the accept
    /// path carries no registration and is not narrowed, as in `dispatch.rs`.
    fn can_view(&self, _client: ClientId, data: &Arc<dyn ClientData>, _global: GlobalId) -> bool {
        data.downcast_ref::<crate::glue::ClientState>()
            .is_none_or(|data| data.registration.allows_interface(self.entry.global.name))
    }

    fn bind(
        self: Arc<Self>,
        handle: &Handle,
        state: &mut State,
        client: ClientId,
        _global: GlobalId,
        object: ObjectId,
    ) -> Arc<dyn ObjectData<State>> {
        let info = handle.object_info(object.clone());
        let (version, protocol_id) = info.as_ref().map_or((1, 0), |info| (info.version, info.id));
        let (object_handle, client_number) = self
            .hooks
            .track(&self.entry, client, object, self.entry.global, version);
        let data = Arc::new(PluginObject {
            hooks: self.hooks.clone(),
            entry: Arc::clone(&self.entry),
            handle: object_handle,
        });
        // A bind that raced the end of the protocol is ended on the next turn, once the object has its data.
        if self.entry.ended.load(Ordering::Acquire) {
            self.hooks.wake();
            return data;
        }
        self.hooks.deliver(
            handle,
            state,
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
        data
    }
}

impl ObjectData<State> for PluginObject {
    fn request(
        self: Arc<Self>,
        handle: &Handle,
        state: &mut State,
        client: ClientId,
        message: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData<State>>> {
        let Ok(info) = handle.object_info(message.sender_id.clone()) else {
            return None;
        };
        let desc = info.interface.requests.get(usize::from(message.opcode))?;
        let ended = self.entry.ended.load(Ordering::Acquire);
        // The new object a request makes is recorded before the plugin hears of it, so it may send events on it at once.
        let mut child: Option<Arc<dyn ObjectData<State>>> = None;
        let mut args: Vec<InArg<'_>> = Vec::with_capacity(message.args.len());
        for arg in &message.args {
            args.push(match arg {
                Argument::Int(value) => InArg::Int(*value),
                Argument::Uint(value) => InArg::Uint(*value),
                Argument::Fixed(value) => InArg::Fixed(f64::from(*value) / 256.0),
                Argument::Str(text) => InArg::Str(text.as_deref().map(|text| text.as_bytes())),
                Argument::Array(bytes) => InArg::Array(bytes),
                Argument::Fd(fd) => InArg::Fd(fd.as_raw_fd()),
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
                    InArg::NewId {
                        handle: object_handle,
                        id: protocol_id,
                        interface: interface.name,
                    }
                }
                Argument::Object(id) if id.is_null() => InArg::Object {
                    handle: 0,
                    id: 0,
                    interface: "",
                },
                Argument::Object(id) => {
                    let interface = id.interface().name;
                    if NODE_INTERFACES.contains(&interface) {
                        InArg::Node {
                            node: state.plugin_node_of(id),
                            id: id.protocol_id(),
                            interface,
                        }
                    } else {
                        InArg::Object {
                            handle: self.hooks.handle_of(id),
                            id: id.protocol_id(),
                            interface,
                        }
                    }
                }
            });
        }
        // The request of a protocol that ended is dropped, and the object it made is ended on the next turn, once it has its data.
        if ended {
            if child.is_some() {
                self.hooks.wake();
            }
            return child;
        }
        let client_number = self.hooks.client_number(&client);
        self.hooks.deliver(
            handle,
            state,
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

    fn destroyed(self: Arc<Self>, handle: &Handle, state: &mut State, client: ClientId, object: ObjectId) {
        let client_number = self.hooks.client_number(&client);
        let interface = lock(&self.hooks.protocols().table)
            .objects
            .get(&self.handle)
            .map_or("", |record| record.interface.name);
        if !self.entry.ended.load(Ordering::Acquire) {
            self.hooks.deliver(
                handle,
                state,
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
        }
        lock(&self.hooks.protocols().table).forget(self.handle);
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
        let event_unknown = r#"<protocol name="x"><interface name="a" version="1"><event name="made"><arg name="id" type="new_id" interface="b"/></event></interface></protocol>"#;
        assert!(
            parsed(event_unknown)
                .err()
                .expect("refused")
                .contains("the event a.made makes an object of the interface b, which the XML does not declare")
        );
        let event_untyped = r#"<protocol name="x"><interface name="a" version="1"><event name="made"><arg name="id" type="new_id"/></event></interface></protocol>"#;
        assert!(
            parsed(event_untyped)
                .err()
                .expect("refused")
                .contains("the event a.made makes an object of an interface it does not name")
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

    const MAKER: &str = r#"<protocol name="test_make">
  <interface name="test_make_manager_v1" version="1">
    <request name="watch"><arg name="output" type="object" interface="wl_output"/></request>
    <event name="offer"><arg name="id" type="new_id" interface="test_offer_v1"/></event>
    <event name="on"><arg name="output" type="object" interface="wl_output" allow-null="true"/></event>
  </interface>
  <interface name="test_offer_v1" version="1">
    <event name="value"><arg name="value" type="int"/></event>
    <event name="split"><arg name="id" type="new_id" interface="test_offer_v1"/></event>
    <event name="gone" type="destructor"/>
  </interface>
</protocol>"#;

    #[test]
    fn events_may_make_objects_of_any_interface_of_the_protocol_their_own_too() {
        let parsed = parsed(MAKER).expect("a protocol whose events make objects is servable");
        let manager = parsed.interfaces["test_make_manager_v1"];
        let offer = parsed.interfaces["test_offer_v1"];
        let made = |interface: &Interface, at: usize| interface.events[at].child_interface.map(|made| made.name);
        assert_eq!(made(manager, 0), Some("test_offer_v1"));
        assert_eq!(
            made(offer, 1),
            Some("test_offer_v1"),
            "an event makes an object of its own interface"
        );
        assert_eq!(destructor_event(offer), Some(2));
        assert_eq!(destructor_event(manager), None);
    }

    struct NoClientData;
    impl wayland_backend::server::ClientData for NoClientData {}

    /// A client of a backend of its own: what the table records objects for.
    fn client() -> (
        wayland_backend::server::Backend<()>,
        ClientId,
        std::os::unix::net::UnixStream,
    ) {
        let backend = wayland_backend::server::Backend::<()>::new().expect("a backend");
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let client = backend
            .handle()
            .insert_client(ours, Arc::new(NoClientData))
            .expect("a client");
        (backend, client, theirs)
    }

    #[test]
    fn an_event_makes_an_object_once_names_nodes_for_the_compositors_objects_and_the_end_queues_the_live_ones() {
        let hooks = PluginHooks::new();
        let owner = HookOwner {
            generation: 1,
            plugin: "maker".to_owned(),
            rank: 0,
            active: true,
        };
        let id = hooks
            .serve_protocol(&owner, MAKER, "test_make_manager_v1", 1, Box::new(Quiet))
            .expect("served");
        let (_backend, client, _socket) = client();
        let manager = {
            let mut table = lock(&hooks.protocols().table);
            let entry = Arc::clone(&table.entries[0]);
            let (manager, _) = table.record(&entry, client, ObjectId::null(), entry.global, 1, Life::Live);
            manager
        };
        let send = |object: u64, opcode: u32, args: Vec<OutArg>| hooks.protocol_send("maker", object, opcode, args);
        let refusal = |result: Result<(), ProtocolError>| match result {
            Err(ProtocolError::Type(why)) => why,
            other => panic!("refused as a type error, not {other:?}"),
        };

        // A compositor's object crosses as a node, never as a handle.
        assert_eq!(
            send(manager, 1, vec![OutArg::Node(0)]),
            Ok(()),
            "null where the XML allows it"
        );
        assert_eq!(send(manager, 1, vec![OutArg::Node(7)]), Ok(()));
        assert!(refusal(send(manager, 1, vec![OutArg::Object(manager)])).contains("takes a node"));
        assert_eq!(
            hooks.protocol_send("another", manager, 1, vec![OutArg::Node(0)]),
            Err(ProtocolError::Refused(manager))
        );

        // An object made for an event exists once an event names it, and only one may.
        assert!(matches!(
            hooks.protocol_create("maker", manager, "nope_v1"),
            Err(ProtocolError::Type(why)) if why.contains("has no interface named nope_v1")
        ));
        let offer = hooks
            .protocol_create("maker", manager, "test_offer_v1")
            .expect("an offer is made");
        assert!(refusal(send(offer, 0, vec![OutArg::Int(1)])).contains("is not sent yet"));
        assert!(refusal(send(manager, 0, vec![OutArg::NewId(manager)])).contains("already sent"));
        assert_eq!(send(manager, 0, vec![OutArg::NewId(offer)]), Ok(()));
        assert!(refusal(send(manager, 0, vec![OutArg::NewId(offer)])).contains("already sent"));
        assert_eq!(
            send(offer, 0, vec![OutArg::Int(1)]),
            Ok(()),
            "events follow the one that makes it"
        );
        let other = hooks
            .protocol_create("maker", offer, "test_make_manager_v1")
            .expect("made");
        assert!(
            refusal(send(offer, 1, vec![OutArg::NewId(other)])).contains("where the event makes one of test_offer_v1")
        );
        assert_eq!(lock(&hooks.protocols().table).outbox.len(), 4);

        // The end forgets what was never sent and queues the end of the rest; nothing more is made for it.
        lock(&hooks.protocols().table).outbox.clear();
        hooks.remove(id);
        let table = lock(&hooks.protocols().table);
        assert!(!table.objects.contains_key(&other));
        match table.outbox.as_slice() {
            [Outgoing::End { plugin, objects }] => {
                assert_eq!(&**plugin, "maker");
                assert_eq!(objects, &[manager, offer]);
            }
            _ => panic!("one end is queued"),
        }
        drop(table);
        assert_eq!(
            hooks.protocol_create("maker", offer, "test_offer_v1"),
            Err(ProtocolError::Stale(offer))
        );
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
