//! The client of PipeWire: the one thread of the process that reads the graph and writes to it.
//!
//! It starts the first time a generation gets the `audio` service and runs for the rest of the process, so a reload keeps it and its
//! connection. It binds every node the service follows (to hear its `Props` and its info), the links (for a stream's target) and the
//! `default` metadata, feeds each event into the [`AudioGraph`], and publishes the graph's reading after it ([`super::publish_raw`]). A
//! plugin's write arrives as an [`AudioCommand`] on a channel the loop reads; the client confirms it once PipeWire has taken it (a core sync after the
//! write is answered), so the write's value stops overriding the graph's only when the graph has it.
//!
//! A connection that cannot be made or is lost publishes `not-running` and is tried again after [`RECONNECT_DELAY`]; the writes that wait
//! for an answer then fail `unavailable`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::{Node, NodeListener};
use pipewire::proxy::ProxyT;
use pipewire::registry::{GlobalObject, RegistryRc};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{Object, Pod, Property, PropertyFlags, Value, ValueArray};
use pipewire::spa::utils::dict::DictRef;
use pipewire::types::ObjectType;

use super::graph::{AudioGraph, Props};
use super::{
    AudioCommand, Flow, Reading, Reply, Volumes, confirm_write, linear, props_reported, publish_raw, write_sent,
};
use crate::backend::Reason;

/// How long the client waits before it connects again after a failure.
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// The core's object id. An error naming it means the whole connection is gone.
const CORE_ID: u32 = 0;

/// The way into the loop of the connection there is now; none while there is none.
static SENDER: Mutex<Option<pipewire::channel::Sender<AudioCommand>>> = Mutex::new(None);

fn sender() -> MutexGuard<'static, Option<pipewire::channel::Sender<AudioCommand>>> {
    SENDER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `command` to the client's loop; gives it back when there is no connection.
pub(super) fn send(command: AudioCommand) -> Result<(), AudioCommand> {
    match sender().as_ref() {
        Some(sender) => sender.send(command),
        None => Err(command),
    }
}

/// Starts the client's thread.
pub(super) fn start() {
    let started = std::thread::Builder::new()
        .name("gnoblin-services-pipewire".to_owned())
        .spawn(run);
    if started.is_err() {
        publish_raw(Reading::without(Reason::NotRunning));
    }
}

/// Connects, reads until the connection is lost, and connects again, for the rest of the process.
fn run() {
    pipewire::init();
    loop {
        // A connection that could not be made and one that was lost read the same: PipeWire is not there now.
        let _ = run_once();
        *sender() = None;
        publish_raw(Reading::without(Reason::NotRunning));
        std::thread::sleep(RECONNECT_DELAY);
    }
}

/// A bound node: its proxy id (what core errors name), its listener and the proxy. The listener drops first: it is a hook in the proxy's
/// list, and removing it after the proxy is destroyed writes into freed memory.
struct HeldNode {
    proxy: u32,
    _listener: NodeListener,
    node: Node,
}

/// The bound `default` metadata, as [`HeldNode`].
struct HeldMetadata {
    _listener: MetadataListener,
    metadata: Metadata,
}

/// What a sync the client sent waits to do when the core answers it.
enum SyncWait {
    /// The first sync: every global there at the start has been announced, and the client has bound the ones it follows.
    Start,
    /// The second sync, sent once the first was answered: the `Props` and info of the nodes bound at the start have arrived, so the
    /// graph read so far is the graph, volumes included.
    Ready,
    /// The write numbered `serial` of node `id` was taken.
    Write { id: u32, serial: u64 },
    /// A `set_default` was taken.
    Default(Reply),
}

/// Everything the callbacks of one connection share.
struct PipewireClient {
    graph: RefCell<AudioGraph>,
    nodes: RefCell<HashMap<u32, HeldNode>>,
    metadata: RefCell<Option<HeldMetadata>>,
    waiting: RefCell<HashMap<i32, SyncWait>>,
    core: CoreRc,
    mainloop: MainLoopRc,
}

impl PipewireClient {
    /// Publishes what the graph reads now.
    fn publish(&self) {
        publish_raw(self.graph.borrow().reading());
    }

    /// The connection is gone: the loop ends, and [`run`] connects again.
    fn lost(&self) {
        self.mainloop.quit();
    }

    /// Sends a sync and keeps what its answer does.
    fn sync(&self, waiting: SyncWait) {
        match self.core.sync(0) {
            Ok(seq) => {
                self.waiting.borrow_mut().insert(seq.seq(), waiting);
            }
            Err(_) => self.answer(waiting, false),
        }
    }

    /// Does what a sync waited for: `taken` when the core answered it, false when the connection went first.
    fn answer(&self, waiting: SyncWait, taken: bool) {
        match waiting {
            SyncWait::Start => {
                if taken {
                    self.sync(SyncWait::Ready);
                }
            }
            SyncWait::Ready => {
                if taken {
                    self.graph.borrow_mut().synced();
                    self.publish();
                }
            }
            SyncWait::Write { id, serial } => confirm_write(id, serial),
            SyncWait::Default(reply) => reply.settle(if taken {
                Ok(())
            } else {
                Err((
                    "unavailable",
                    "the connection to PipeWire was lost before it took the write".to_owned(),
                ))
            }),
        }
    }

    /// A plugin's write.
    fn command(&self, command: AudioCommand) {
        match command {
            AudioCommand::Props {
                id,
                serial,
                volumes,
                muted,
            } => {
                let channels = self.graph.borrow().channel_count(id);
                let written = self
                    .nodes
                    .borrow()
                    .get(&id)
                    .and_then(|held| props_pod(channels, volumes.as_ref(), muted).map(|pod| (held, pod)).ok())
                    .map(|(held, pod)| {
                        if let Some(pod) = Pod::from_bytes(&pod) {
                            write_sent(id, serial);
                            held.node.set_param(ParamType::Props, 0, pod);
                        }
                    })
                    .is_some();
                if written {
                    self.sync(SyncWait::Write { id, serial });
                } else {
                    // The node went (or the write could not be put in a pod): the graph's value stands.
                    confirm_write(id, serial);
                }
            }
            AudioCommand::SetDefault { id, reply } => {
                let target = {
                    let graph = self.graph.borrow();
                    if !graph.has_metadata() {
                        Err((
                            "unavailable",
                            "PipeWire has no `default` metadata: no session manager runs".to_owned(),
                        ))
                    } else {
                        graph
                            .device(id)
                            .map(|(name, direction)| (name.to_owned(), direction))
                            .ok_or(("not_found", format!("node {id} is no longer in PipeWire's graph")))
                    }
                };
                let (name, direction) = match target {
                    Ok(target) => target,
                    Err(failure) => return reply.settle(Err(failure)),
                };
                let key = match direction {
                    Flow::Output => "default.configured.audio.sink",
                    Flow::Input => "default.configured.audio.source",
                };
                let value = serde_json::json!({ "name": name }).to_string();
                if let Some(held) = self.metadata.borrow().as_ref() {
                    held.metadata
                        .set_property(0, key, Some("Spa:String:JSON"), Some(&value));
                }
                self.sync(SyncWait::Default(reply));
            }
        }
    }
}

/// The `Props` param that writes `volumes` (on a node of `channels` channels) and `muted`, as bytes of a pod.
fn props_pod(channels: usize, volumes: Option<&Volumes>, muted: Option<bool>) -> Result<Vec<u8>, String> {
    let mut properties = Vec::new();
    match volumes {
        Some(Volumes::Each(each)) => properties.push(Property {
            key: pipewire::spa::sys::SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: Value::ValueArray(ValueArray::Float(
                each.iter().map(|volume| linear(*volume) as f32).collect(),
            )),
        }),
        // A node that has not told its channels yet takes the one volume of the whole node.
        Some(Volumes::All(volume)) if channels == 0 => properties.push(Property {
            key: pipewire::spa::sys::SPA_PROP_volume,
            flags: PropertyFlags::empty(),
            value: Value::Float(linear(*volume) as f32),
        }),
        Some(Volumes::All(volume)) => properties.push(Property {
            key: pipewire::spa::sys::SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: Value::ValueArray(ValueArray::Float(vec![linear(*volume) as f32; channels])),
        }),
        None => {}
    }
    if let Some(muted) = muted {
        properties.push(Property {
            key: pipewire::spa::sys::SPA_PROP_mute,
            flags: PropertyFlags::empty(),
            value: Value::Bool(muted),
        });
    }
    let object = Value::Object(Object {
        type_: pipewire::spa::sys::SPA_TYPE_OBJECT_Props,
        id: pipewire::spa::sys::SPA_PARAM_Props,
        properties,
    });
    PodSerializer::serialize(Cursor::new(Vec::new()), &object)
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|error| format!("{error:?}"))
}

/// The linear channel volumes and the mute a `Props` param carries, each when it carries it.
fn read_props(pod: &Pod) -> (Option<Vec<f32>>, Option<bool>) {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(pod.as_bytes()) else {
        return (None, None);
    };
    let mut channels = None;
    let mut muted = None;
    for property in object.properties {
        match (property.key, property.value) {
            (pipewire::spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(volumes))) => {
                channels = Some(volumes);
            }
            (pipewire::spa::sys::SPA_PROP_mute, Value::Bool(flag)) => muted = Some(flag),
            _ => {}
        }
    }
    (channels, muted)
}

/// The properties of a dictionary, as the graph keeps them.
fn props_of(dict: &DictRef) -> Props {
    dict.iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// One connection, from connect to loss.
fn run_once() -> Result<(), pipewire::Error> {
    let mainloop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let session = Rc::new(PipewireClient {
        graph: RefCell::new(AudioGraph::default()),
        nodes: RefCell::new(HashMap::new()),
        metadata: RefCell::new(None),
        waiting: RefCell::new(HashMap::new()),
        core: core.clone(),
        mainloop: mainloop.clone(),
    });

    let _core_listener = {
        let done = Rc::clone(&session);
        let failed = Rc::clone(&session);
        core.add_listener_local()
            .done(move |id, seq| {
                if id == CORE_ID {
                    let waiting = done.waiting.borrow_mut().remove(&seq.seq());
                    if let Some(waiting) = waiting {
                        done.answer(waiting, true);
                    }
                }
            })
            .error(move |id, _seq, _res, _message| {
                // An error on a node the client bound drops that node; any other error means the connection is gone.
                let node = failed
                    .nodes
                    .borrow()
                    .iter()
                    .find_map(|(global, held)| (held.proxy == id).then_some(*global));
                match node {
                    Some(global) if id != CORE_ID => {
                        failed.nodes.borrow_mut().remove(&global);
                    }
                    _ => failed.lost(),
                }
            })
            .register()
    };

    let _registry_listener = {
        let added = Rc::clone(&session);
        let removed = Rc::clone(&session);
        let bind_registry = registry.clone();
        registry
            .add_listener_local()
            .global(move |global| bind(&added, &bind_registry, global))
            .global_remove(move |id| {
                removed.nodes.borrow_mut().remove(&id);
                removed.graph.borrow_mut().removed(id);
                if !removed.graph.borrow().has_metadata() {
                    *removed.metadata.borrow_mut() = None;
                }
                removed.publish();
            })
            .register()
    };

    let (commands, receiver) = pipewire::channel::channel();
    let _commands = {
        let session = Rc::clone(&session);
        receiver.attach(mainloop.loop_(), move |command| session.command(command))
    };
    *sender() = Some(commands);
    session.sync(SyncWait::Start);

    mainloop.run();

    *sender() = None;
    let waiting: Vec<SyncWait> = session
        .waiting
        .borrow_mut()
        .drain()
        .map(|(_, waiting)| waiting)
        .collect();
    for waiting in waiting {
        session.answer(waiting, false);
    }
    // The node and metadata listeners hold the session, and the session holds them: the cycle breaks only here.
    session.nodes.borrow_mut().clear();
    *session.metadata.borrow_mut() = None;
    Ok(())
}

/// Binds a global the service follows: a node of a class it reads, a link, the `default` metadata. Every other global is left alone.
fn bind(session: &Rc<PipewireClient>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
    let Some(props) = global.props.map(props_of) else {
        return;
    };
    let id = global.id;
    match global.type_ {
        ObjectType::Node => {
            if !session.graph.borrow_mut().node_added(id, props) {
                return;
            }
            let Ok(node) = registry.bind::<Node, _>(global) else {
                return;
            };
            let proxy = node.upcast_ref().id();
            let listener = {
                let info = Rc::clone(session);
                let param = Rc::clone(session);
                node.add_listener_local()
                    .info(move |node_info| {
                        if let Some(props) = node_info.props() {
                            info.graph.borrow_mut().node_info(id, props_of(props));
                            info.publish();
                        }
                    })
                    .param(move |_seq, kind, _index, _next, pod| {
                        if kind != ParamType::Props {
                            return;
                        }
                        if let Some(pod) = pod {
                            let (channels, muted) = read_props(pod);
                            props_reported(id);
                            param.graph.borrow_mut().node_props(id, channels, muted);
                            param.publish();
                        }
                    })
                    .register()
            };
            node.subscribe_params(&[ParamType::Props]);
            session.nodes.borrow_mut().insert(
                id,
                HeldNode {
                    proxy,
                    _listener: listener,
                    node,
                },
            );
        }
        ObjectType::Link => {
            let end = |key: &str| props.get(key).and_then(|value| value.parse::<u32>().ok());
            if let (Some(output), Some(input)) = (end("link.output.node"), end("link.input.node")) {
                session.graph.borrow_mut().link_added(id, output, input);
            }
        }
        ObjectType::Metadata => {
            if props.get("metadata.name").map(String::as_str) != Some("default") {
                return;
            }
            let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
                return;
            };
            let listener = {
                let session = Rc::clone(session);
                metadata
                    .add_listener_local()
                    .property(move |subject, key, _type, value| {
                        if subject == CORE_ID {
                            session.graph.borrow_mut().metadata_property(key, value);
                            session.publish();
                        }
                        0
                    })
                    .register()
            };
            session.graph.borrow_mut().metadata_added(id);
            *session.metadata.borrow_mut() = Some(HeldMetadata {
                _listener: listener,
                metadata,
            });
        }
        _ => return,
    }
    session.publish();
}
