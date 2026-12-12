//! `audio`: the sound devices and the applications' streams, from PipeWire.
//!
//! The client (`pipewire`, with the feature `pipewire`) runs on a thread of the library's own for the rest of the process once the first
//! generation gets the service. It folds PipeWire's registry into an [`AudioGraph`](graph::AudioGraph) and publishes the [`Reading`] the graph makes
//! ([`publish_raw`]). A generation's objects read the published reading as it is; the turn a change posts compares it with what the
//! generation last told and tells what differs: a device or a stream that came or went, the defaults, and each property of a device or a
//! stream ([`tell`]).
//!
//! A write (a volume, a mute, a default) goes to the client's thread as an [`AudioCommand`]. A volume or a mute reads as written from the
//! call on: the write is kept over the client's readings ([`WriteOverlay`]) until PipeWire has taken it and reported the node's `Props` (PipeWire before 1.4.10, such as 1.4.2 in Debian 13, reports none after a write, so the write then stays until the next report), so a reading the client publishes in between
//! does not flick it back. `set_default` hands the plugin a core `operation` (`gnoblin_core::private::operation_begin`) that the client
//! settles once PipeWire has taken the write.

#[cfg(feature = "pipewire")]
mod graph;
#[cfg(feature = "pipewire")]
mod pipewire;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{ErrorCode, Fail, Obj, Res, Val};

use crate::backend::{Reason, Reply, ServiceReading};

/// The highest volume a plugin may set: 150 % on the cubic scale, as desktops' sliders allow.
const MAX_VOLUME: f64 = 1.5;

/// Which way sound goes through a device or a stream, as the catalog's `audio_direction` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Output,
    Input,
}

impl Flow {
    fn name(self) -> &'static str {
        match self {
            Flow::Output => "output",
            Flow::Input => "input",
        }
    }
}

/// One sound device: a sink or a source node.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeviceReading {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) direction: Flow,
    /// 0 to 1.5, cubic, rounded to four places.
    pub(crate) volume: f64,
    pub(crate) muted: bool,
    /// Each channel's volume, cubic, rounded to four places.
    pub(crate) channels: Vec<f64>,
}

/// One application's stream: a stream node.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StreamReading {
    pub(crate) app_name: String,
    pub(crate) app_id: String,
    pub(crate) icon_name: String,
    pub(crate) direction: Flow,
    pub(crate) volume: f64,
    pub(crate) muted: bool,
    /// The node id of the device its links join it to.
    pub(crate) target: Option<u32>,
}

/// What the service reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reading {
    /// Why the readings are not PipeWire's; [`Reason::None`] while they are.
    pub(crate) reason: Reason,
    /// By PipeWire node id.
    pub(crate) devices: BTreeMap<u32, DeviceReading>,
    /// By PipeWire node id.
    pub(crate) streams: BTreeMap<u32, StreamReading>,
    pub(crate) default_output: Option<u32>,
    pub(crate) default_input: Option<u32>,
}

impl Reading {
    /// What the service reads before the client answered.
    const STARTING: Reading = Reading::without(Reason::Starting);

    /// A reading of no PipeWire, for `reason`: no devices, no streams.
    pub(crate) const fn without(reason: Reason) -> Reading {
        Reading {
            reason,
            devices: BTreeMap::new(),
            streams: BTreeMap::new(),
            default_output: None,
            default_input: None,
        }
    }

    fn available(&self) -> bool {
        self.reason == Reason::None
    }

    fn default_of(&self, direction: Flow) -> Option<u32> {
        match direction {
            Flow::Output => self.default_output,
            Flow::Input => self.default_input,
        }
    }
}

/// The cubic volume `wpctl` shows for a linear one, rounded to four places: what a write of it reads back as, whatever float rounding the
/// trip through PipeWire's `f32` adds.
pub(crate) fn cubic(linear: f64) -> f64 {
    round(linear.max(0.0).cbrt())
}

/// The linear volume PipeWire holds for a cubic one.
pub(crate) fn linear(cubic: f64) -> f64 {
    cubic.powi(3)
}

/// The volume of channels at `cubic` volumes: the cube root of the mean of their linear volumes. 0 for no channels.
pub(crate) fn volume_of(cubic_channels: &[f64]) -> f64 {
    if cubic_channels.is_empty() {
        return 0.0;
    }
    let mean = cubic_channels.iter().map(|volume| linear(*volume)).sum::<f64>() / cubic_channels.len() as f64;
    cubic(mean)
}

fn round(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// A volume a plugin wrote.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Volumes {
    /// Every channel at one cubic volume.
    All(f64),
    /// Each channel at its own, in the node's order.
    Each(Vec<f64>),
}

/// What a plugin asks of the client.
pub(crate) enum AudioCommand {
    /// Write the volume or the mute of node `id`: the write numbered `serial` ([`WriteOverlay`]).
    Props {
        id: u32,
        serial: u64,
        volumes: Option<Volumes>,
        muted: Option<bool>,
    },
    /// Make device `id` the configured default of its direction.
    SetDefault { id: u32, reply: Reply },
}

/// Sends `command` to the client; gives it back when the client is not connected.
fn send(command: AudioCommand) -> Result<(), AudioCommand> {
    #[cfg(feature = "pipewire")]
    return pipewire::send(command);
    #[cfg(not(feature = "pipewire"))]
    Err(command)
}

/// A write of a plugin that PipeWire has not taken yet: the node reads as written until then.
#[derive(Clone, Debug, Default)]
struct VolumeWrite {
    /// The number of the last write, which the client confirms.
    serial: u64,
    volumes: Option<Volumes>,
    muted: Option<bool>,
    /// PipeWire reported the node's `Props` since the write was sent.
    reported: bool,
    /// The core answered the sync after the write.
    synced: bool,
}

/// The client's last reading and the writes kept over it.
struct WriteOverlay {
    raw: Reading,
    written: BTreeMap<u32, VolumeWrite>,
    serial: u64,
}

impl WriteOverlay {
    /// The core answered the sync after the write numbered `serial` of node `id`: true when that dropped the write.
    fn confirm(&mut self, id: u32, serial: u64) -> bool {
        let Some(written) = self.written.get_mut(&id).filter(|written| written.serial <= serial) else {
            return false;
        };
        if written.reported {
            self.written.remove(&id);
            true
        } else {
            written.synced = true;
            false
        }
    }

    /// PipeWire reported the `Props` of node `id`.
    fn reported(&mut self, id: u32) {
        if let Some(written) = self.written.get_mut(&id) {
            if written.synced {
                self.written.remove(&id);
            } else {
                written.reported = true;
            }
        }
    }

    /// Records the write numbered `serial` as sent to PipeWire.
    fn sent(&mut self, id: u32, serial: u64) {
        if let Some(written) = self.written.get_mut(&id).filter(|written| written.serial == serial) {
            written.reported = false;
        }
    }

    /// The client's reading with the writes it has not confirmed.
    fn applied(&self) -> Reading {
        let mut reading = self.raw.clone();
        for (id, written) in &self.written {
            if let Some(device) = reading.devices.get_mut(id) {
                if let Some(volumes) = &written.volumes {
                    device.channels = match volumes {
                        Volumes::All(volume) => vec![round(*volume); device.channels.len()],
                        Volumes::Each(each) => each.iter().copied().map(round).collect(),
                    };
                    device.volume = match volumes {
                        Volumes::All(volume) => round(*volume),
                        Volumes::Each(each) => volume_of(each),
                    };
                }
                if let Some(muted) = written.muted {
                    device.muted = muted;
                }
            } else if let Some(stream) = reading.streams.get_mut(id) {
                match &written.volumes {
                    Some(Volumes::All(volume)) => stream.volume = round(*volume),
                    Some(Volumes::Each(each)) => stream.volume = volume_of(each),
                    None => {}
                }
                if let Some(muted) = written.muted {
                    stream.muted = muted;
                }
            }
        }
        reading
    }
}

/// The process's reading of PipeWire, which every generation's objects read.
static AUDIO: ServiceReading<Reading> = ServiceReading::new(Reading::STARTING, tell);

static WRITES: Mutex<WriteOverlay> = Mutex::new(WriteOverlay {
    raw: Reading::STARTING,
    written: BTreeMap::new(),
    serial: 0,
});

fn writes() -> MutexGuard<'static, WriteOverlay> {
    // A panic while the lock was held left whole values (each is replaced in one assignment), so they are still read.
    WRITES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The client's new reading of the graph.
pub(crate) fn publish_raw(raw: Reading) {
    let mut writes = writes();
    writes
        .written
        .retain(|id, _| raw.devices.contains_key(id) || raw.streams.contains_key(id));
    writes.raw = raw;
    AUDIO.publish(writes.applied());
}

/// Keeps a write over the client's readings and publishes it; the number the client confirms it with.
fn keep_write(id: u32, volumes: Option<Volumes>, muted: Option<bool>) -> u64 {
    let mut writes = writes();
    writes.serial += 1;
    let serial = writes.serial;
    let written = writes.written.entry(id).or_default();
    written.serial = serial;
    written.reported = false;
    written.synced = false;
    if volumes.is_some() {
        written.volumes = volumes;
    }
    if muted.is_some() {
        written.muted = muted;
    }
    AUDIO.publish(writes.applied());
    serial
}

/// The client sent the write numbered `serial` of node `id` to PipeWire: a `Props` reported before this is not its effect.
pub(crate) fn write_sent(id: u32, serial: u64) {
    writes().sent(id, serial);
}

/// PipeWire took the writes of node `id` up to `serial`: the node reads what the client reads once it has reported its `Props` since the
/// write, unless a later write waits. PipeWire before 1.4.10 (1.4.2 in Debian 13) reports nothing after a write; the write then stays until the next report.
pub(crate) fn confirm_write(id: u32, serial: u64) {
    let mut writes = writes();
    if writes.confirm(id, serial) {
        AUDIO.publish(writes.applied());
    }
}

/// PipeWire reported the `Props` of node `id`: a write the core already answered is over, and one it has not answered has been taken.
/// The client publishes the reading after this.
pub(crate) fn props_reported(id: u32) {
    writes().reported(id);
}

/// What a generation's objects are: the service, and the handle of each device and stream it was given or told of, which the library
/// holds while the node is in the graph, so the node is the same object each time.
struct AudioGeneration {
    service: Obj,
    /// The reading its listeners know.
    told: Reading,
    devices: BTreeMap<u32, Obj>,
    streams: BTreeMap<u32, Obj>,
}

thread_local! {
    /// The generations of this thread that have the service.
    static GENERATIONS: RefCell<BTreeMap<GnoblinCtx, AudioGeneration>> = const { RefCell::new(BTreeMap::new()) };
}

/// The state of an `audio_device`: its node, and the values it read when it was last told, which it keeps reading after the node went.
struct DeviceState {
    id: u32,
    last: DeviceReading,
}

/// The state of an `audio_stream`, as [`DeviceState`].
struct StreamState {
    id: u32,
    last: StreamReading,
}

/// Starts the client, once for the process.
fn start_client() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        #[cfg(feature = "pipewire")]
        pipewire::start();
        #[cfg(not(feature = "pipewire"))]
        publish_raw(Reading::without(Reason::Unsupported));
    });
}

/// The generation of `cx` got the service: it is told every later change, and the client runs.
fn attach(cx: &Cx<'_>) -> Res<()> {
    let ctx = cx.ctx();
    let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
    AUDIO.subscribe(ctx, g.poster());
    let generation = AudioGeneration {
        service: cx.me(),
        told: AUDIO.reading(),
        devices: BTreeMap::new(),
        streams: BTreeMap::new(),
    };
    GENERATIONS.with(|generations| generations.borrow_mut().insert(ctx, generation));
    start_client();
    Ok(())
}

/// Generation `ctx` ended: it is told nothing more, and its objects went with it.
pub(crate) fn forget(ctx: GnoblinCtx) {
    AUDIO.unsubscribe(ctx);
    GENERATIONS.with(|generations| generations.borrow_mut().remove(&ctx));
}

/// The handle of device `id` in the generation of `cx`, made and held the first time; `last` is what it reads once the device went.
fn device_handle(cx: &Cx<'_>, id: u32, last: &DeviceReading) -> Res<Obj> {
    let ctx = cx.ctx();
    if let Some(obj) = GENERATIONS.with(|generations| generations.borrow().get(&ctx)?.devices.get(&id).copied()) {
        return Ok(obj);
    }
    let obj = cx.spawn("audio_device", DeviceState { id, last: last.clone() })?;
    cx.hold(obj)?;
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.devices.insert(id, obj);
        }
    });
    Ok(obj)
}

/// The handle of stream `id`, as [`device_handle`].
fn stream_handle(cx: &Cx<'_>, id: u32, last: &StreamReading) -> Res<Obj> {
    let ctx = cx.ctx();
    if let Some(obj) = GENERATIONS.with(|generations| generations.borrow().get(&ctx)?.streams.get(&id).copied()) {
        return Ok(obj);
    }
    let obj = cx.spawn("audio_stream", StreamState { id, last: last.clone() })?;
    cx.hold(obj)?;
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.streams.insert(id, obj);
        }
    });
    Ok(obj)
}

/// Device `id` as a value for the plugin, with a reference it releases; none for a device not in the graph.
fn device_value(cx: &Cx<'_>, id: Option<u32>) -> Res<Val> {
    let Some((id, device)) =
        id.and_then(|id| AUDIO.with_reading(|reading| reading.devices.get(&id).cloned().map(|device| (id, device))))
    else {
        return Ok(Val::None);
    };
    let obj = device_handle(cx, id, &device)?;
    cx.handout(obj)
}

/// The properties of a device that read differently in `old` and `new`, in catalog order.
fn device_differences(old: &DeviceReading, new: &DeviceReading) -> Vec<&'static str> {
    [
        ("name", old.name != new.name),
        ("description", old.description != new.description),
        ("volume", old.volume != new.volume),
        ("muted", old.muted != new.muted),
        ("channels", old.channels != new.channels),
    ]
    .into_iter()
    .filter_map(|(name, differs)| differs.then_some(name))
    .collect()
}

/// The properties of a stream that read differently in `old` and `new`, in catalog order.
fn stream_differences(old: &StreamReading, new: &StreamReading) -> Vec<&'static str> {
    [
        ("app_name", old.app_name != new.app_name),
        ("app_id", old.app_id != new.app_id),
        ("icon_name", old.icon_name != new.icon_name),
        ("volume", old.volume != new.volume),
        ("muted", old.muted != new.muted),
        ("target", old.target != new.target),
    ]
    .into_iter()
    .filter_map(|(name, differs)| differs.then_some(name))
    .collect()
}

/// The turn a change posted to generation `ctx`: tells what reads differently from what it last told.
fn tell(ctx: GnoblinCtx) {
    let now = AUDIO.reading();
    let Some((service, told)) = GENERATIONS.with(|generations| {
        let mut generations = generations.borrow_mut();
        let generation = generations.get_mut(&ctx)?;
        Some((generation.service, std::mem::replace(&mut generation.told, now.clone())))
    }) else {
        return;
    };
    if told == now {
        return;
    }
    let _ = crate::object::with_lib(|lib| {
        let _ = lib.with_cx(ctx, service, |cx| tell_changes(cx, &told, &now));
        lib.flush(ctx);
    });
}

/// Tells the generation of `cx` (whose service `cx` is about) what differs between `told` and `now`.
fn tell_changes(cx: &Cx<'_>, told: &Reading, now: &Reading) {
    let ctx = cx.ctx();
    let held = |devices: bool, id: u32| {
        GENERATIONS.with(|generations| {
            let generations = generations.borrow();
            let generation = generations.get(&ctx)?;
            let handles = if devices {
                &generation.devices
            } else {
                &generation.streams
            };
            handles.get(&id).copied()
        })
    };
    for (id, device) in &now.devices {
        match told.devices.get(id) {
            None => {
                if let Ok(obj) = device_handle(cx, *id, device) {
                    let _ = cx.with_state::<DeviceState, _>(obj, |state| state.last = device.clone());
                    cx.emit("device_added", vec![cx.object_value(obj)]);
                }
            }
            Some(old) => {
                if let Some(obj) = held(true, *id) {
                    let _ = cx.with_state::<DeviceState, _>(obj, |state| state.last = device.clone());
                    for name in device_differences(old, device) {
                        cx.changed_on(obj, name);
                    }
                }
            }
        }
    }
    for (id, old) in &told.devices {
        if now.devices.contains_key(id) {
            continue;
        }
        let Ok(obj) = held(true, *id).map_or_else(|| device_handle(cx, *id, old), Ok) else {
            continue;
        };
        let _ = cx.with_state::<DeviceState, _>(obj, |state| state.last = old.clone());
        cx.emit_on(obj, "removed", Vec::new());
        cx.emit("device_removed", vec![cx.object_value(obj)]);
        let_go(cx, true, *id, obj);
    }
    for (id, stream) in &now.streams {
        match told.streams.get(id) {
            None => {
                if let Ok(obj) = stream_handle(cx, *id, stream) {
                    let _ = cx.with_state::<StreamState, _>(obj, |state| state.last = stream.clone());
                    cx.emit("stream_added", vec![cx.object_value(obj)]);
                }
            }
            Some(old) => {
                if let Some(obj) = held(false, *id) {
                    let _ = cx.with_state::<StreamState, _>(obj, |state| state.last = stream.clone());
                    for name in stream_differences(old, stream) {
                        cx.changed_on(obj, name);
                    }
                }
            }
        }
    }
    for (id, old) in &told.streams {
        if now.streams.contains_key(id) {
            continue;
        }
        let Ok(obj) = held(false, *id).map_or_else(|| stream_handle(cx, *id, old), Ok) else {
            continue;
        };
        let _ = cx.with_state::<StreamState, _>(obj, |state| state.last = old.clone());
        cx.emit_on(obj, "removed", Vec::new());
        cx.emit("stream_removed", vec![cx.object_value(obj)]);
        let_go(cx, false, *id, obj);
    }
    let service = [
        ("available", told.available() != now.available()),
        ("reason", told.reason != now.reason),
        ("default_output", told.default_output != now.default_output),
        ("default_input", told.default_input != now.default_input),
        ("devices", !told.devices.keys().eq(now.devices.keys())),
        ("streams", !told.streams.keys().eq(now.streams.keys())),
    ];
    for (name, differs) in service {
        if differs {
            cx.changed(name);
        }
    }
    for direction in [Flow::Output, Flow::Input] {
        if told.default_of(direction) != now.default_of(direction)
            && let Ok(value) = cx.enum_val("audio_direction", direction.name())
        {
            cx.emit("default_changed", vec![value]);
        }
    }
}

/// The node `id` went: the library lets go of its handle once the signals that carry it are told, and forgets it.
fn let_go(cx: &Cx<'_>, device: bool, id: u32, obj: Obj) {
    let ctx = cx.ctx();
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            let handles = if device {
                &mut generation.devices
            } else {
                &mut generation.streams
            };
            handles.remove(&id);
        }
    });
    cx.later_on(obj, move |cx| cx.unhold(obj));
}

/// A write of the volume or the mute of node `id` by the generation `ctx`: it reads as written from now on, and goes to PipeWire.
fn write(ctx: GnoblinCtx, id: u32, volumes: Option<Volumes>, muted: Option<bool>) -> Res<()> {
    let present = AUDIO.with_reading(|reading| reading.devices.contains_key(&id) || reading.streams.contains_key(&id));
    if !present {
        return Err(Fail::refused(
            ErrorCode::NotFound,
            format!("node {id} is no longer in PipeWire's graph"),
        ));
    }
    let serial = keep_write(id, volumes.clone(), muted);
    let command = AudioCommand::Props {
        id,
        serial,
        volumes,
        muted,
    };
    if send(command).is_err() {
        confirm_write(id, serial);
        return Err(Fail::refused(
            ErrorCode::Unavailable,
            "the library is not connected to PipeWire",
        ));
    }
    // The write tells its own change to the generation that made it (the protocol queues it); its turn must not tell it again.
    let applied = AUDIO.reading();
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            if let (Some(told), Some(now)) = (generation.told.devices.get_mut(&id), applied.devices.get(&id)) {
                told.volume = now.volume;
                told.muted = now.muted;
            }
            if let (Some(told), Some(now)) = (generation.told.streams.get_mut(&id), applied.streams.get(&id)) {
                told.volume = now.volume;
                told.muted = now.muted;
            }
        }
    });
    Ok(())
}

/// A volume a plugin wrote, checked against the catalog's range.
fn checked_volume(value: f64, what: &str) -> Res<f64> {
    if value.is_finite() && (0.0..=MAX_VOLUME).contains(&value) {
        Ok(value)
    } else {
        Err(Fail::refused(
            ErrorCode::InvalidArgument,
            format!("{what} must be from 0 to {MAX_VOLUME}, not {value}"),
        ))
    }
}

/// `set_default(device)`: the core operation the client settles.
fn set_default(cx: &Cx<'_>, device: &Val) -> Res<Val> {
    let obj = device.object()?;
    let id = cx
        .with_state::<DeviceState, _>(obj, |state| state.id)
        .map_err(|_| Fail::type_error("set_default takes an AudioDevice"))?;
    let reply = Reply::begin(cx.ctx())?;
    let handle = reply.handle();
    if let Err(AudioCommand::SetDefault { reply, .. }) = send(AudioCommand::SetDefault { id, reply }) {
        reply.settle(Err((
            "unavailable",
            "the library is not connected to PipeWire".to_owned(),
        )));
    }
    Ok(handle)
}

/// The device a getter reads: the graph's while it is there, else the last it read.
fn device_now<R>(state: &DeviceState, read: impl FnOnce(&DeviceReading) -> R) -> R {
    AUDIO.with_reading(|reading| read(reading.devices.get(&state.id).unwrap_or(&state.last)))
}

/// The stream a getter reads, as [`device_now`].
fn stream_now<R>(state: &StreamState, read: impl FnOnce(&StreamReading) -> R) -> R {
    AUDIO.with_reading(|reading| read(reading.streams.get(&state.id).unwrap_or(&state.last)))
}

pub(crate) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("audio")
        .ctor(|cx, _| attach(cx))
        .get("available", |_, _| {
            Ok(Val::Bool(AUDIO.with_reading(Reading::available)))
        })
        .get("reason", |_, _| {
            Ok(Val::Text(AUDIO.with_reading(|reading| reading.reason.text())))
        })
        .get("default_output", |_, cx| {
            device_value(cx, AUDIO.with_reading(|reading| reading.default_output))
        })
        .get("default_input", |_, cx| {
            device_value(cx, AUDIO.with_reading(|reading| reading.default_input))
        })
        .get("devices", |_, cx| {
            let devices = AUDIO.with_reading(|reading| reading.devices.clone());
            let mut values = Vec::with_capacity(devices.len());
            for (id, device) in &devices {
                values.push(cx.handout(device_handle(cx, *id, device)?)?);
            }
            Ok(Val::List(values))
        })
        .get("streams", |_, cx| {
            let streams = AUDIO.with_reading(|reading| reading.streams.clone());
            let mut values = Vec::with_capacity(streams.len());
            for (id, stream) in &streams {
                values.push(cx.handout(stream_handle(cx, *id, stream)?)?);
            }
            Ok(Val::List(values))
        })
        .method_ref("set_default", |_, cx, args| set_default(cx, &args[0]));
    let _ = builder
        .class::<DeviceState>("audio_device")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a device is read from `Audio.devices`, not made",
            ))
        })
        .get("id", |state, _| Ok(Val::Uint(u64::from(state.id))))
        .get("name", |state, _| {
            Ok(Val::Text(device_now(state, |device| device.name.clone())))
        })
        .get("description", |state, _| {
            Ok(Val::Text(device_now(state, |device| device.description.clone())))
        })
        .get("direction", |state, cx| {
            cx.enum_val("audio_direction", device_now(state, |device| device.direction).name())
        })
        .get("volume", |state, _| {
            Ok(Val::Double(device_now(state, |device| device.volume)))
        })
        .set("volume", |state, cx, value| {
            let volume = checked_volume(value.double()?, "a volume")?;
            write(cx.ctx(), state.id, Some(Volumes::All(volume)), None)
        })
        .get("muted", |state, _| {
            Ok(Val::Bool(device_now(state, |device| device.muted)))
        })
        .set("muted", |state, cx, value| {
            write(cx.ctx(), state.id, None, Some(value.bool()?))
        })
        .get("channels", |state, _| {
            Ok(Val::List(device_now(state, |device| {
                device.channels.iter().copied().map(Val::Double).collect()
            })))
        })
        .method_ref("set_channels", |state, cx, args| {
            let volumes = args[0]
                .list()?
                .iter()
                .map(|volume| checked_volume(volume.double()?, "a channel's volume"))
                .collect::<Res<Vec<f64>>>()?;
            let channels = device_now(state, |device| device.channels.len());
            if volumes.len() != channels {
                return Err(Fail::refused(
                    ErrorCode::InvalidArgument,
                    format!("the device has {channels} channels, not {}", volumes.len()),
                ));
            }
            write(cx.ctx(), state.id, Some(Volumes::Each(volumes)), None)?;
            Ok(Val::None)
        });
    let _ = builder
        .class::<StreamState>("audio_stream")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a stream is read from `Audio.streams`, not made",
            ))
        })
        .get("id", |state, _| Ok(Val::Uint(u64::from(state.id))))
        .get("app_name", |state, _| {
            Ok(Val::Text(stream_now(state, |stream| stream.app_name.clone())))
        })
        .get("app_id", |state, _| {
            Ok(Val::Text(stream_now(state, |stream| stream.app_id.clone())))
        })
        .get("icon_name", |state, _| {
            Ok(Val::Text(stream_now(state, |stream| stream.icon_name.clone())))
        })
        .get("direction", |state, cx| {
            cx.enum_val("audio_direction", stream_now(state, |stream| stream.direction).name())
        })
        .get("volume", |state, _| {
            Ok(Val::Double(stream_now(state, |stream| stream.volume)))
        })
        .set("volume", |state, cx, value| {
            let volume = checked_volume(value.double()?, "a volume")?;
            write(cx.ctx(), state.id, Some(Volumes::All(volume)), None)
        })
        .get("muted", |state, _| {
            Ok(Val::Bool(stream_now(state, |stream| stream.muted)))
        })
        .set("muted", |state, cx, value| {
            write(cx.ctx(), state.id, None, Some(value.bool()?))
        })
        .get("target", |state, cx| {
            device_value(cx, stream_now(state, |stream| stream.target))
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cubic_volume_survives_the_trip_through_pipewires_linear_f32() {
        for volume in [0.0, 0.05, 0.37, 0.5, 0.8333, 1.0, 1.5] {
            let held = linear(volume) as f32;
            assert_eq!(cubic(f64::from(held)), volume, "{volume}");
        }
        assert_eq!(cubic(0.125), 0.5);
        assert_eq!(cubic(-0.1), 0.0, "a negative linear volume reads 0");
    }

    #[test]
    fn the_volume_of_channels_is_the_cube_root_of_their_mean_linear_volume() {
        assert_eq!(volume_of(&[]), 0.0);
        assert_eq!(volume_of(&[0.5, 0.5]), 0.5);
        // 1 and 0 linear average to 0.5 linear, which wpctl shows as 0.79.
        assert_eq!(volume_of(&[1.0, 0.0]), 0.7937);
    }

    fn device(volume: f64, channels: usize) -> DeviceReading {
        DeviceReading {
            name: "sink-a".to_owned(),
            description: "Sink A".to_owned(),
            direction: Flow::Output,
            volume,
            muted: false,
            channels: vec![volume; channels],
        }
    }

    #[test]
    fn a_write_reads_over_the_clients_reading_until_it_is_confirmed() {
        let mut raw = Reading::without(Reason::None);
        raw.devices.insert(7, device(1.0, 2));
        let mut writes = WriteOverlay {
            raw,
            written: BTreeMap::new(),
            serial: 0,
        };
        writes.written.insert(
            7,
            VolumeWrite {
                serial: 1,
                volumes: Some(Volumes::All(0.25)),
                muted: Some(true),
                ..VolumeWrite::default()
            },
        );
        let applied = writes.applied();
        let written = &applied.devices[&7];
        assert_eq!((written.volume, written.muted), (0.25, true));
        assert_eq!(written.channels, [0.25, 0.25], "every channel takes the volume");
        writes.written.insert(
            7,
            VolumeWrite {
                serial: 2,
                volumes: Some(Volumes::Each(vec![1.0, 0.0])),
                muted: None,
                ..VolumeWrite::default()
            },
        );
        let applied = writes.applied();
        assert_eq!(applied.devices[&7].channels, [1.0, 0.0]);
        assert_eq!(applied.devices[&7].volume, 0.7937);
        assert!(
            !applied.devices[&7].muted,
            "a write that leaves the mute keeps the client's"
        );
    }

    #[test]
    fn a_write_stays_until_the_node_reports_its_props_after_the_write() {
        let mut raw = Reading::without(Reason::None);
        raw.devices.insert(7, device(1.0, 2));
        let mut writes = WriteOverlay {
            raw,
            written: BTreeMap::new(),
            serial: 0,
        };
        let write = |serial, volume| VolumeWrite {
            serial,
            volumes: Some(Volumes::All(volume)),
            ..VolumeWrite::default()
        };
        writes.written.insert(7, write(1, 0.25));
        // The core answers and PipeWire reported nothing since the write: the write stays.
        assert!(!writes.confirm(7, 1));
        assert_eq!(writes.applied().devices[&7].volume, 0.25);
        // The next report of the node's Props ends it.
        writes.reported(7);
        assert!(writes.written.is_empty());
        assert_eq!(writes.applied().devices[&7].volume, 1.0);

        // A report before the answer (the usual order) lets the answer drop the write.
        writes.written.insert(7, write(2, 0.5));
        writes.sent(7, 2);
        writes.reported(7);
        assert_eq!(
            writes.applied().devices[&7].volume,
            0.5,
            "the report alone keeps it until the answer"
        );
        assert!(writes.confirm(7, 2));
        assert!(writes.written.is_empty());

        // A later write replaces a kept one and starts over: the older answer and report do not end it.
        writes.written.insert(7, write(3, 0.25));
        assert!(!writes.confirm(7, 3));
        writes.written.insert(7, write(4, 0.75));
        writes.sent(7, 4);
        assert!(
            !writes.confirm(7, 3),
            "an answer to an older write leaves the newer one"
        );
        assert_eq!(writes.applied().devices[&7].volume, 0.75);
    }

    #[test]
    fn a_device_reads_its_changed_properties_in_catalog_order() {
        let old = device(0.5, 2);
        let mut new = old.clone();
        new.volume = 0.6;
        new.channels = vec![0.6, 0.6];
        new.muted = true;
        assert_eq!(device_differences(&old, &new), ["volume", "muted", "channels"]);
        assert!(device_differences(&old, &old.clone()).is_empty());
    }
}
