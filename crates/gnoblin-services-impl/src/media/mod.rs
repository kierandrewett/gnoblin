//! `media`: the media players of the session, read from MPRIS (`org.mpris.MediaPlayer2.*` on the session bus).
//!
//! The client (`mpris`, with the feature `dbus`) runs on the library's D-Bus thread for the rest of the process once the first generation
//! gets the service. It follows every bus name of the namespace, reads a player's properties whenever the player says one changed and
//! folds them into a [`PlayerReading`] ([`PlayerReading::fold`]), and puts it in the [`Reading`] the service publishes ([`MEDIA`]). A
//! generation's objects read the published reading as it is; the turn a change posts compares it with what the generation last told and
//! tells what differs: a player that came or left, `active`, and each property of a player ([`tell`]).
//!
//! A player's position is not read again and again. Each player has a [`Clock`] that starts at the last `Position` the client read (or
//! the last `Seeked`) and runs at the player's `Rate` while it plays, so a getter computes the position from the time it is asked and
//! nothing polls.
//!
//! A control (`play`, `seek`, `raise`, ...) is a core `operation` ([`Reply`]): the call goes to the client's thread as a [`MediaCommand`], and the
//! client settles the operation once the player's D-Bus method has returned. A write of the player's own `volume`, `loop_state` or
//! `shuffle` reads as written from the call on, and goes to the client as a [`MediaCommand::Set`]; a player that refuses it is read again.

#[cfg(feature = "dbus")]
mod mpris;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{ErrorCode, Fail, Obj, Res, Val};

use crate::backend::{Reason, Reply, ServiceReading};

/// A number that orders what happened in this process: a player's `instance` is the stamp it appeared with, and its `started` the stamp it
/// last started playing with.
fn stamp() -> u64 {
    static STAMP: AtomicU64 = AtomicU64::new(0);
    STAMP.fetch_add(1, Ordering::Relaxed) + 1
}

/// What a player is doing, as the catalog's `playback_state` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Playback {
    Playing,
    Paused,
    Stopped,
}

impl Playback {
    fn name(self) -> &'static str {
        match self {
            Playback::Playing => "playing",
            Playback::Paused => "paused",
            Playback::Stopped => "stopped",
        }
    }

    /// MPRIS's `PlaybackStatus`. Anything else, and no status, is `Stopped`.
    fn from_status(status: Option<&str>) -> Playback {
        match status {
            Some(status) if status.eq_ignore_ascii_case("playing") => Playback::Playing,
            Some(status) if status.eq_ignore_ascii_case("paused") => Playback::Paused,
            _ => Playback::Stopped,
        }
    }
}

/// What a player repeats, as the catalog's `loop_state` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Loop {
    None,
    Track,
    Playlist,
}

impl Loop {
    /// The values in the order of the catalog's `loop_state`, which numbers them from 1.
    const ALL: [Loop; 3] = [Loop::None, Loop::Track, Loop::Playlist];

    fn name(self) -> &'static str {
        match self {
            Loop::None => "none",
            Loop::Track => "track",
            Loop::Playlist => "playlist",
        }
    }

    /// The text MPRIS's `LoopStatus` has for it.
    pub(crate) fn status(self) -> &'static str {
        match self {
            Loop::None => "None",
            Loop::Track => "Track",
            Loop::Playlist => "Playlist",
        }
    }

    /// MPRIS's `LoopStatus`; none for a status this does not know.
    fn from_status(status: &str) -> Option<Loop> {
        Loop::ALL
            .into_iter()
            .find(|value| value.status().eq_ignore_ascii_case(status))
    }
}

/// A player's position as a clock: where it was at the moment `since` and how fast it runs from there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Clock {
    /// Seconds into the track at `since`, or now while `since` is none.
    base: f64,
    /// Since when the position has moved at `rate`; none while it stands still.
    since: Option<Instant>,
    /// Seconds of track per second of time: MPRIS's `Rate`.
    rate: f64,
}

/// How far the position a player reports may be from the clock's before the clock is set to it. The player's reply takes a moment and
/// its clock has its own idea of a second, so two readings of the same moment differ a little.
const DRIFT: f64 = 1.0;

impl Clock {
    const STILL: Clock = Clock {
        base: 0.0,
        since: None,
        rate: 1.0,
    };

    /// The position at `now`, never before the start.
    pub(crate) fn at(&self, now: Instant) -> f64 {
        let moved = self.since.map_or(0.0, |since| {
            now.saturating_duration_since(since).as_secs_f64() * self.rate
        });
        (self.base + moved).max(0.0)
    }

    /// The clock after the player's state was read again at `now`: it plays (`playing`) at `rate`, and `read` is the `Position` it
    /// reported, when it did. A change of `playing` or `rate` sets the clock again, from `read` or from where the clock stood; so does
    /// a position that is further from the clock's than [`DRIFT`] (the player seeked without telling, or the track changed). Anything
    /// else leaves the clock as it is, so reading a player again does not tell a position that did not move.
    pub(crate) fn settled(&self, now: Instant, playing: bool, rate: f64, read: Option<f64>) -> Clock {
        let here = self.at(now);
        let moved = playing != self.since.is_some() || rate != self.rate;
        let set = |base: f64| Clock {
            base,
            since: playing.then_some(now),
            rate,
        };
        match read {
            Some(position) if moved || (position - here).abs() > DRIFT => set(position.max(0.0)),
            None if moved => set(here),
            _ => *self,
        }
    }

    /// The clock after the player said it sought to `position` seconds, at `now`.
    pub(crate) fn seeked(&self, now: Instant, position: f64, playing: bool) -> Clock {
        Clock {
            base: position.max(0.0),
            since: playing.then_some(now),
            rate: self.rate,
        }
    }

    /// The clock standing still where it is at `now`.
    fn frozen(&self, now: Instant) -> Clock {
        Clock {
            base: self.at(now),
            since: None,
            rate: self.rate,
        }
    }
}

/// A value of a D-Bus property a player sent, as the fold reads it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Prop {
    Bool(bool),
    Double(f64),
    Int(i64),
    Text(String),
    Texts(Vec<String>),
}

/// Properties by their D-Bus names.
pub(crate) type Props = BTreeMap<String, Prop>;

/// What a read of a player returns: the properties of `org.mpris.MediaPlayer2` and of its `Player` interface, and the entries of the
/// player's `Metadata` (`xesam:title`, `mpris:length`, ...).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Raw {
    pub(crate) root: Props,
    pub(crate) player: Props,
    pub(crate) metadata: Props,
}

impl Raw {
    fn flag(props: &Props, name: &str) -> Option<bool> {
        match props.get(name) {
            Some(Prop::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    fn text<'a>(props: &'a Props, name: &str) -> Option<&'a str> {
        match props.get(name) {
            Some(Prop::Text(value)) => Some(value),
            _ => None,
        }
    }

    fn number(props: &Props, name: &str) -> Option<f64> {
        match props.get(name) {
            Some(Prop::Double(value)) if value.is_finite() => Some(*value),
            Some(Prop::Int(value)) => Some(*value as f64),
            _ => None,
        }
    }
}

/// One media player.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayerReading {
    /// What this player is in this process: the stamp it appeared with. A player that restarts under the same bus name is another.
    pub(crate) instance: u64,
    /// The stamp of the last time it started playing; 0 when it never did.
    pub(crate) started: u64,
    pub(crate) bus_name: String,
    pub(crate) identity: String,
    pub(crate) desktop_entry: String,
    pub(crate) playback: Playback,
    pub(crate) title: String,
    pub(crate) artist: Vec<String>,
    pub(crate) album: String,
    pub(crate) art_url: String,
    /// Seconds, when the player gave a length.
    pub(crate) length: Option<f64>,
    /// The object path MPRIS names the track with (`mpris:trackid`), which `SetPosition` needs.
    pub(crate) track_id: Option<String>,
    pub(crate) clock: Clock,
    pub(crate) can_play: bool,
    pub(crate) can_pause: bool,
    pub(crate) can_seek: bool,
    pub(crate) can_go_next: bool,
    pub(crate) can_go_previous: bool,
    pub(crate) can_raise: bool,
    /// None for a player that has no `Volume`.
    pub(crate) volume: Option<f64>,
    /// None for a player that has no `LoopStatus`.
    pub(crate) loop_state: Option<Loop>,
    /// None for a player that has no `Shuffle`.
    pub(crate) shuffle: Option<bool>,
}

/// The prefix of a player's bus name.
const PREFIX: &str = "org.mpris.MediaPlayer2.";

impl PlayerReading {
    /// The player `bus_name` as `raw` says, at `now`. `position` is the `Position` the client read, when the player answered it, and
    /// `before` what the service read of this player last: its clock is set again from `position` only where [`Clock::settled`] says so, and
    /// a track that changed without a position starts at 0.
    ///
    /// A property the player did not send reads as its stock: no text, no length, false for a `can_*` (and for all of them when
    /// `CanControl` is false, but `can_raise`), no volume, loop or shuffle. The identity is the bus name without its prefix when the
    /// player gave none, and a length of zero or less is no length. A `xesam:artist` that is one text reads as a list of it.
    pub(crate) fn fold(
        bus_name: &str,
        raw: &Raw,
        position: Option<f64>,
        before: Option<&PlayerReading>,
        now: Instant,
    ) -> PlayerReading {
        let text = |name: &str| Raw::text(&raw.metadata, name).unwrap_or_default().to_owned();
        let control = Raw::flag(&raw.player, "CanControl").unwrap_or(true);
        let can = |name: &str| control && Raw::flag(&raw.player, name).unwrap_or(false);
        let playback = Playback::from_status(Raw::text(&raw.player, "PlaybackStatus"));
        let track_id = match raw.metadata.get("mpris:trackid") {
            Some(Prop::Text(id)) if !id.is_empty() => Some(id.clone()),
            _ => None,
        };
        let rate = Raw::number(&raw.player, "Rate")
            .filter(|rate| *rate > 0.0)
            .unwrap_or(1.0);
        let new_track = before.is_some_and(|before| before.track_id != track_id);
        let clock = before.map_or(Clock::STILL, |before| before.clock).settled(
            now,
            playback == Playback::Playing,
            rate,
            position.or(new_track.then_some(0.0)),
        );
        PlayerReading {
            instance: before.map_or(0, |before| before.instance),
            started: before.map_or(0, |before| before.started),
            bus_name: bus_name.to_owned(),
            identity: Raw::text(&raw.root, "Identity")
                .filter(|identity| !identity.is_empty())
                .map_or_else(
                    || bus_name.strip_prefix(PREFIX).unwrap_or(bus_name).to_owned(),
                    str::to_owned,
                ),
            desktop_entry: Raw::text(&raw.root, "DesktopEntry").unwrap_or_default().to_owned(),
            playback,
            title: text("xesam:title"),
            artist: match raw.metadata.get("xesam:artist") {
                Some(Prop::Texts(artists)) => artists.clone(),
                Some(Prop::Text(artist)) => vec![artist.clone()],
                _ => Vec::new(),
            },
            album: text("xesam:album"),
            art_url: text("mpris:artUrl"),
            length: Raw::number(&raw.metadata, "mpris:length")
                .map(|micros| micros / 1_000_000.0)
                .filter(|seconds| *seconds > 0.0),
            track_id,
            clock,
            can_play: can("CanPlay"),
            can_pause: can("CanPause"),
            can_seek: can("CanSeek"),
            can_go_next: can("CanGoNext"),
            can_go_previous: can("CanGoPrevious"),
            can_raise: Raw::flag(&raw.root, "CanRaise").unwrap_or(false),
            volume: Raw::number(&raw.player, "Volume").map(|volume| volume.max(0.0)),
            loop_state: Raw::text(&raw.player, "LoopStatus").and_then(Loop::from_status),
            shuffle: Raw::flag(&raw.player, "Shuffle"),
        }
    }

    /// The position in seconds at `now`: the clock's, within the track when its length is known.
    pub(crate) fn position(&self, now: Instant) -> f64 {
        let position = self.clock.at(now);
        self.length.map_or(position, |length| position.min(length))
    }

    /// The properties that read differently in `self` and `other`, in catalog order, but `bus_name`, which never changes.
    fn differences(&self, other: &PlayerReading) -> Vec<&'static str> {
        [
            ("identity", self.identity != other.identity),
            ("desktop_entry", self.desktop_entry != other.desktop_entry),
            ("playback", self.playback != other.playback),
            ("title", self.title != other.title),
            ("artist", self.artist != other.artist),
            ("album", self.album != other.album),
            ("art_url", self.art_url != other.art_url),
            ("length", self.length != other.length),
            ("position", self.clock != other.clock),
            ("can_play", self.can_play != other.can_play),
            ("can_pause", self.can_pause != other.can_pause),
            ("can_seek", self.can_seek != other.can_seek),
            ("can_go_next", self.can_go_next != other.can_go_next),
            ("can_go_previous", self.can_go_previous != other.can_go_previous),
            ("can_raise", self.can_raise != other.can_raise),
            ("volume", self.volume_value() != other.volume_value()),
            ("loop_state", self.loop_value() != other.loop_value()),
            ("shuffle", self.shuffle_value() != other.shuffle_value()),
        ]
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect()
    }

    /// Whether the track `self` plays reads differently from the one `other` does.
    fn track_differs(&self, other: &PlayerReading) -> bool {
        self.title != other.title
            || self.artist != other.artist
            || self.album != other.album
            || self.art_url != other.art_url
            || self.length != other.length
            || self.track_id != other.track_id
    }

    fn volume_value(&self) -> f64 {
        self.volume.unwrap_or(0.0)
    }

    fn loop_value(&self) -> Loop {
        self.loop_state.unwrap_or(Loop::None)
    }

    fn shuffle_value(&self) -> bool {
        self.shuffle.unwrap_or(false)
    }
}

/// What the service reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reading {
    /// Why the readings are not the session bus's; [`Reason::None`] while they are.
    pub(crate) reason: Reason,
    /// By instance, which is the order the players appeared in.
    pub(crate) players: BTreeMap<u64, PlayerReading>,
}

impl Reading {
    /// What the service reads before the client answered.
    const STARTING: Reading = Reading::without(Reason::Starting);

    /// A reading of no session bus, for `reason`: no players.
    pub(crate) const fn without(reason: Reason) -> Reading {
        Reading {
            reason,
            players: BTreeMap::new(),
        }
    }

    fn available(&self) -> bool {
        self.reason == Reason::None
    }

    /// The instance of the player that last started playing: the one with the greatest `started`. A player that left is not in
    /// `players`, so the one that started before it is the answer then. None while no player played.
    pub(crate) fn active(&self) -> Option<u64> {
        self.players
            .values()
            .filter(|player| player.started > 0)
            .max_by_key(|player| player.started)
            .map(|player| player.instance)
    }

    /// `player` is what the client read of its instance: it replaces the last reading, or is the first. A player that is playing and was
    /// not playing in the last reading (or has none) has just started playing.
    pub(crate) fn put(&mut self, mut player: PlayerReading) {
        let before = self.players.get(&player.instance);
        let was_playing = before.is_some_and(|before| before.playback == Playback::Playing);
        player.started = if player.playback == Playback::Playing && !was_playing {
            stamp()
        } else {
            before.map_or(0, |before| before.started)
        };
        self.players.insert(player.instance, player);
    }

    /// The player of `instance` left.
    pub(crate) fn remove(&mut self, instance: u64) {
        self.players.remove(&instance);
    }
}

/// A call of a control the client makes on a player.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PlayerCall {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// `Seek`, by this many microseconds.
    Seek(i64),
    /// `SetPosition` of the track `track`, to this many microseconds.
    SetPosition {
        track: String,
        micros: i64,
    },
    /// `Raise`, on the player's `org.mpris.MediaPlayer2`.
    Raise,
}

/// A write of a property of a player's `Player` interface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Write {
    Volume(f64),
    Loop(Loop),
    Shuffle(bool),
}

/// What a plugin asks of the client.
pub(crate) enum MediaCommand {
    /// Make `call` on the player `instance` and settle `reply` with how it went.
    Call {
        instance: u64,
        call: PlayerCall,
        reply: Reply,
    },
    /// Write a property of the player `instance`.
    Set { instance: u64, write: Write },
}

/// Sends `command` to the client; gives it back when the client is not connected.
fn send(command: MediaCommand) -> Result<(), MediaCommand> {
    #[cfg(feature = "dbus")]
    return mpris::send(command);
    #[cfg(not(feature = "dbus"))]
    Err(command)
}

/// The process's reading of the session's players, which every generation's objects read.
static MEDIA: ServiceReading<Reading> = ServiceReading::new(Reading::STARTING, tell);

/// What a generation's objects are: the service, and the handle of each player it was given or told of, which the library holds while the
/// player is on the bus, so the player is the same object each time.
struct MediaGeneration {
    service: Obj,
    /// The reading its listeners know.
    told: Reading,
    /// By instance.
    players: BTreeMap<u64, Obj>,
}

thread_local! {
    /// The generations of this thread that have the service.
    static GENERATIONS: RefCell<BTreeMap<GnoblinCtx, MediaGeneration>> = const { RefCell::new(BTreeMap::new()) };
}

/// The state of a `media_player`: its instance, and the values it read when it was last told, which it keeps reading after the player left.
struct PlayerState {
    instance: u64,
    last: PlayerReading,
}

/// Starts the client, once for the process.
fn start_client() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        #[cfg(feature = "dbus")]
        mpris::start();
        #[cfg(not(feature = "dbus"))]
        MEDIA.publish(Reading::without(Reason::Unsupported));
    });
}

/// The generation of `cx` got the service: it is told every later change, and the client runs.
fn attach(cx: &Cx<'_>) -> Res<()> {
    let ctx = cx.ctx();
    let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
    MEDIA.subscribe(ctx, g.poster());
    let generation = MediaGeneration {
        service: cx.me(),
        told: MEDIA.reading(),
        players: BTreeMap::new(),
    };
    GENERATIONS.with(|generations| generations.borrow_mut().insert(ctx, generation));
    start_client();
    Ok(())
}

/// Generation `ctx` ended: it is told nothing more, and its objects went with it.
pub(crate) fn forget(ctx: GnoblinCtx) {
    MEDIA.unsubscribe(ctx);
    GENERATIONS.with(|generations| generations.borrow_mut().remove(&ctx));
}

/// The handle of the player `instance` in the generation of `cx`, made and held the first time; `last` is what it reads once the player
/// left.
fn player_handle(cx: &Cx<'_>, instance: u64, last: &PlayerReading) -> Res<Obj> {
    let ctx = cx.ctx();
    if let Some(obj) = held(ctx, instance) {
        return Ok(obj);
    }
    let obj = cx.spawn(
        "media_player",
        PlayerState {
            instance,
            last: last.clone(),
        },
    )?;
    cx.hold(obj)?;
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.players.insert(instance, obj);
        }
    });
    Ok(obj)
}

/// The handle generation `ctx` holds for the player `instance`.
fn held(ctx: GnoblinCtx, instance: u64) -> Option<Obj> {
    GENERATIONS.with(|generations| generations.borrow().get(&ctx)?.players.get(&instance).copied())
}

/// The player `instance` as a value for the plugin, with a reference it releases; none for a player that is not on the bus.
fn player_value(cx: &Cx<'_>, instance: Option<u64>) -> Res<Val> {
    let Some(player) =
        instance.and_then(|instance| MEDIA.with_reading(|reading| reading.players.get(&instance).cloned()))
    else {
        return Ok(Val::None);
    };
    let obj = player_handle(cx, player.instance, &player)?;
    cx.handout(obj)
}

/// The turn a change posted to generation `ctx`: tells what reads differently from what it last told.
fn tell(ctx: GnoblinCtx) {
    let now = MEDIA.reading();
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
    for (instance, player) in &now.players {
        match told.players.get(instance) {
            None => {
                if let Ok(obj) = player_handle(cx, *instance, player) {
                    let _ = cx.with_state::<PlayerState, _>(obj, |state| state.last = player.clone());
                    cx.emit("player_added", vec![cx.object_value(obj)]);
                }
            }
            Some(old) => {
                if let Some(obj) = held(ctx, *instance) {
                    let _ = cx.with_state::<PlayerState, _>(obj, |state| state.last = player.clone());
                    for name in old.differences(player) {
                        cx.changed_on(obj, name);
                    }
                    if old.track_differs(player) {
                        cx.emit_on(obj, "track_changed", Vec::new());
                    }
                }
            }
        }
    }
    for (instance, old) in &told.players {
        if now.players.contains_key(instance) {
            continue;
        }
        let Ok(obj) = held(ctx, *instance).map_or_else(|| player_handle(cx, *instance, old), Ok) else {
            continue;
        };
        let at = Instant::now();
        let _ = cx.with_state::<PlayerState, _>(obj, |state| {
            state.last = old.clone();
            state.last.clock = old.clock.frozen(at);
        });
        cx.emit_on(obj, "removed", Vec::new());
        cx.emit("player_removed", vec![cx.object_value(obj)]);
        let_go(cx, *instance, obj);
    }
    let service = [
        ("available", told.available() != now.available()),
        ("reason", told.reason != now.reason),
        ("players", !told.players.keys().eq(now.players.keys())),
        ("active", told.active() != now.active()),
    ];
    for (name, differs) in service {
        if differs {
            cx.changed(name);
        }
    }
}

/// The player `instance` left: the library lets go of its handle once the signals that carry it are told, and forgets it.
fn let_go(cx: &Cx<'_>, instance: u64, obj: Obj) {
    let ctx = cx.ctx();
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.players.remove(&instance);
        }
    });
    cx.later_on(obj, move |cx| cx.unhold(obj));
}

/// The words for a control a player says it cannot do, as the operation's failure.
fn cannot(player: &PlayerReading, what: &str) -> (&'static str, String) {
    ("unsupported", format!("{} cannot {what}", player.identity))
}

/// A control of the player `instance`: the core operation the client settles. `pick` says which call it is on the player as it reads
/// now, or why it is not made; a failure settles the operation at once.
fn control(
    cx: &Cx<'_>,
    instance: u64,
    pick: impl FnOnce(&PlayerReading) -> Result<PlayerCall, (&'static str, String)>,
) -> Res<Val> {
    let reply = Reply::begin(cx.ctx())?;
    let handle = reply.handle();
    let picked = MEDIA.with_reading(|reading| match reading.players.get(&instance) {
        Some(player) => pick(player),
        None => Err(("not_found", "the player has left the session bus".to_owned())),
    });
    match picked {
        Err(failure) => reply.settle(Err(failure)),
        Ok(call) => {
            if let Err(MediaCommand::Call { reply, .. }) = send(MediaCommand::Call { instance, call, reply }) {
                reply.settle(Err((
                    "unavailable",
                    "the library is not connected to the session bus".to_owned(),
                )));
            }
        }
    }
    Ok(handle)
}

/// A number of seconds as the microseconds MPRIS takes.
fn micros(seconds: f64) -> Result<i64, (&'static str, String)> {
    if seconds.is_finite() {
        Ok((seconds * 1_000_000.0).round() as i64)
    } else {
        Err(("invalid_argument", format!("{seconds} is not a number of seconds")))
    }
}

/// A write of a property of the player `instance` by the generation `ctx`: it reads as written from now on, and goes to the player.
fn write(ctx: GnoblinCtx, instance: u64, write: Write) -> Res<()> {
    let mut failure = None;
    MEDIA.modify(|reading| {
        let Some(player) = reading.players.get_mut(&instance) else {
            failure = Some(Fail::refused(
                ErrorCode::NotFound,
                "the player has left the session bus".to_owned(),
            ));
            return;
        };
        let (present, what) = match write {
            Write::Volume(_) => (player.volume.is_some(), "a volume"),
            Write::Loop(_) => (player.loop_state.is_some(), "a loop state"),
            Write::Shuffle(_) => (player.shuffle.is_some(), "a shuffle state"),
        };
        if !present {
            failure = Some(Fail::refused(
                ErrorCode::Unsupported,
                format!("{} has no way to write {what}", player.identity),
            ));
            return;
        }
        match write {
            Write::Volume(volume) => player.volume = Some(volume),
            Write::Loop(state) => player.loop_state = Some(state),
            Write::Shuffle(shuffle) => player.shuffle = Some(shuffle),
        }
    });
    if let Some(failure) = failure {
        return Err(failure);
    }
    if send(MediaCommand::Set { instance, write }).is_err() {
        return Err(Fail::refused(
            ErrorCode::Unavailable,
            "the library is not connected to the session bus",
        ));
    }
    // The write tells its own change to the generation that made it (the protocol queues it); its turn must not tell it again.
    let applied = MEDIA.with_reading(|reading| reading.players.get(&instance).cloned());
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx)
            && let (Some(told), Some(now)) = (generation.told.players.get_mut(&instance), applied)
        {
            told.volume = now.volume;
            told.loop_state = now.loop_state;
            told.shuffle = now.shuffle;
        }
    });
    Ok(())
}

/// The player a getter reads: the reading's while it is on the bus, else the last it read.
fn player_now<R>(state: &PlayerState, read: impl FnOnce(&PlayerReading) -> R) -> R {
    MEDIA.with_reading(|reading| read(reading.players.get(&state.instance).unwrap_or(&state.last)))
}

pub(crate) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("media")
        .ctor(|cx, _| attach(cx))
        .get("available", |_, _| {
            Ok(Val::Bool(MEDIA.with_reading(Reading::available)))
        })
        .get("reason", |_, _| {
            Ok(Val::Text(MEDIA.with_reading(|reading| reading.reason.text())))
        })
        .get("players", |_, cx| {
            let players = MEDIA.with_reading(|reading| reading.players.clone());
            let mut values = Vec::with_capacity(players.len());
            for (instance, player) in &players {
                values.push(cx.handout(player_handle(cx, *instance, player)?)?);
            }
            Ok(Val::List(values))
        })
        .get("active", |_, cx| player_value(cx, MEDIA.with_reading(Reading::active)));
    let _ = builder
        .class::<PlayerState>("media_player")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a player is read from `Media.players`, not made",
            ))
        })
        .get("bus_name", |state, _| {
            Ok(Val::Text(player_now(state, |player| player.bus_name.clone())))
        })
        .get("identity", |state, _| {
            Ok(Val::Text(player_now(state, |player| player.identity.clone())))
        })
        .get("desktop_entry", |state, _| {
            Ok(Val::Text(player_now(state, |player| player.desktop_entry.clone())))
        })
        .get("playback", |state, cx| {
            cx.enum_val("playback_state", player_now(state, |player| player.playback).name())
        })
        .get("title", |state, _| {
            Ok(Val::Text(player_now(state, |player| player.title.clone())))
        })
        .get("artist", |state, _| {
            Ok(Val::List(player_now(state, |player| {
                player.artist.iter().cloned().map(Val::Text).collect()
            })))
        })
        .get("album", |state, _| {
            Ok(Val::Text(player_now(state, |player| player.album.clone())))
        })
        .get("art_url", |state, _| {
            Ok(Val::Text(player_now(state, |player| player.art_url.clone())))
        })
        .get("length", |state, _| {
            Ok(player_now(state, |player| player.length).map_or(Val::None, Val::Double))
        })
        .get("position", |state, _| {
            let now = Instant::now();
            Ok(Val::Double(player_now(state, |player| player.position(now))))
        })
        .get("can_play", |state, _| {
            Ok(Val::Bool(player_now(state, |player| player.can_play)))
        })
        .get("can_pause", |state, _| {
            Ok(Val::Bool(player_now(state, |player| player.can_pause)))
        })
        .get("can_seek", |state, _| {
            Ok(Val::Bool(player_now(state, |player| player.can_seek)))
        })
        .get("can_go_next", |state, _| {
            Ok(Val::Bool(player_now(state, |player| player.can_go_next)))
        })
        .get("can_go_previous", |state, _| {
            Ok(Val::Bool(player_now(state, |player| player.can_go_previous)))
        })
        .get("can_raise", |state, _| {
            Ok(Val::Bool(player_now(state, |player| player.can_raise)))
        })
        .get("volume", |state, _| {
            Ok(Val::Double(player_now(state, PlayerReading::volume_value)))
        })
        .set("volume", |state, cx, value| {
            let volume = value.double()?;
            if !volume.is_finite() || volume < 0.0 {
                return Err(Fail::refused(
                    ErrorCode::InvalidArgument,
                    format!("a volume must be 0 or more, not {volume}"),
                ));
            }
            write(cx.ctx(), state.instance, Write::Volume(volume))
        })
        .get("loop_state", |state, cx| {
            cx.enum_val("loop_state", player_now(state, PlayerReading::loop_value).name())
        })
        .set("loop_state", |state, cx, value| {
            let id = value.enum_value()?;
            let chosen = usize::try_from(id)
                .ok()
                .and_then(|id| id.checked_sub(1))
                .and_then(|index| Loop::ALL.get(index).copied())
                .ok_or_else(|| Fail::refused(ErrorCode::InvalidArgument, format!("no loop state numbered {id}")))?;
            write(cx.ctx(), state.instance, Write::Loop(chosen))
        })
        .get("shuffle", |state, _| {
            Ok(Val::Bool(player_now(state, PlayerReading::shuffle_value)))
        })
        .set("shuffle", |state, cx, value| {
            write(cx.ctx(), state.instance, Write::Shuffle(value.bool()?))
        })
        .method_ref("play", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_play {
                    Ok(PlayerCall::Play)
                } else {
                    Err(cannot(player, "play"))
                }
            })
        })
        .method_ref("pause", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_pause {
                    Ok(PlayerCall::Pause)
                } else {
                    Err(cannot(player, "pause"))
                }
            })
        })
        .method_ref("toggle", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_play || player.can_pause {
                    Ok(PlayerCall::PlayPause)
                } else {
                    Err(cannot(player, "play or pause"))
                }
            })
        })
        .method_ref("stop", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_play || player.can_pause {
                    Ok(PlayerCall::Stop)
                } else {
                    Err(cannot(player, "stop"))
                }
            })
        })
        .method_ref("next", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_go_next {
                    Ok(PlayerCall::Next)
                } else {
                    Err(cannot(player, "go to the next track"))
                }
            })
        })
        .method_ref("previous", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_go_previous {
                    Ok(PlayerCall::Previous)
                } else {
                    Err(cannot(player, "go to the previous track"))
                }
            })
        })
        .method_ref("seek", |state, cx, args| {
            let offset = args[0].double()?;
            control(cx, state.instance, |player| {
                let micros = micros(offset)?;
                if player.can_seek {
                    Ok(PlayerCall::Seek(micros))
                } else {
                    Err(cannot(player, "seek"))
                }
            })
        })
        .method_ref("set_position", |state, cx, args| {
            let position = args[0].double()?;
            control(cx, state.instance, |player| {
                let micros = micros(position)?;
                if micros < 0 {
                    return Err((
                        "invalid_argument",
                        format!("{position} is before the start of the track"),
                    ));
                }
                if !player.can_seek {
                    return Err(cannot(player, "seek"));
                }
                let track = player.track_id.clone().ok_or_else(|| {
                    (
                        "invalid_state",
                        format!("{} names no track to set a position in", player.identity),
                    )
                })?;
                Ok(PlayerCall::SetPosition { track, micros })
            })
        })
        .method_ref("raise", |state, cx, _| {
            control(cx, state.instance, |player| {
                if player.can_raise {
                    Ok(PlayerCall::Raise)
                } else {
                    Err(cannot(player, "raise its window"))
                }
            })
        });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn props(entries: &[(&str, Prop)]) -> Props {
        entries
            .iter()
            .map(|(name, prop)| ((*name).to_owned(), prop.clone()))
            .collect()
    }

    fn text(value: &str) -> Prop {
        Prop::Text(value.to_owned())
    }

    /// What a complete player sends: playing "Song" by two artists, 200 s long.
    fn complete() -> Raw {
        Raw {
            root: props(&[
                ("Identity", text("Fake Player")),
                ("DesktopEntry", text("fake")),
                ("CanRaise", Prop::Bool(true)),
            ]),
            player: props(&[
                ("PlaybackStatus", text("Playing")),
                ("LoopStatus", text("Track")),
                ("Shuffle", Prop::Bool(true)),
                ("Volume", Prop::Double(0.75)),
                ("Rate", Prop::Double(1.0)),
                ("CanControl", Prop::Bool(true)),
                ("CanPlay", Prop::Bool(true)),
                ("CanPause", Prop::Bool(true)),
                ("CanSeek", Prop::Bool(true)),
                ("CanGoNext", Prop::Bool(true)),
                ("CanGoPrevious", Prop::Bool(false)),
            ]),
            metadata: props(&[
                ("mpris:trackid", text("/track/1")),
                ("mpris:length", Prop::Int(200_000_000)),
                ("mpris:artUrl", text("file:///tmp/art.png")),
                ("xesam:title", text("Song")),
                ("xesam:album", text("Album")),
                ("xesam:artist", Prop::Texts(vec!["A".to_owned(), "B".to_owned()])),
            ]),
        }
    }

    const NAME: &str = "org.mpris.MediaPlayer2.fake";

    #[test]
    fn a_complete_player_reads_as_it_says() {
        let now = Instant::now();
        let player = PlayerReading::fold(NAME, &complete(), Some(12.5), None, now);
        assert_eq!(player.identity, "Fake Player");
        assert_eq!(player.desktop_entry, "fake");
        assert_eq!(player.playback, Playback::Playing);
        assert_eq!((player.title.as_str(), player.album.as_str()), ("Song", "Album"));
        assert_eq!(player.artist, ["A", "B"]);
        assert_eq!(player.art_url, "file:///tmp/art.png");
        assert_eq!(player.length, Some(200.0));
        assert_eq!(player.position(now), 12.5);
        assert_eq!(player.track_id.as_deref(), Some("/track/1"));
        assert!(player.can_play && player.can_pause && player.can_seek && player.can_go_next && player.can_raise);
        assert!(!player.can_go_previous);
        assert_eq!(player.volume, Some(0.75));
        assert_eq!(player.loop_state, Some(Loop::Track));
        assert_eq!(player.shuffle, Some(true));
    }

    #[test]
    fn a_player_that_sends_almost_nothing_reads_its_stock_values() {
        let now = Instant::now();
        let player = PlayerReading::fold(NAME, &Raw::default(), None, None, now);
        assert_eq!(
            player.identity, "fake",
            "the bus name without its prefix when the player has no identity"
        );
        assert_eq!(player.desktop_entry, "");
        assert_eq!(player.playback, Playback::Stopped);
        assert_eq!(
            (player.title.as_str(), player.album.as_str(), player.art_url.as_str()),
            ("", "", "")
        );
        assert!(player.artist.is_empty());
        assert_eq!(player.length, None);
        assert_eq!(player.position(now), 0.0);
        assert_eq!(player.track_id, None);
        assert!(!player.can_play && !player.can_pause && !player.can_seek && !player.can_raise);
        assert_eq!((player.volume, player.loop_state, player.shuffle), (None, None, None));
        assert_eq!(
            (player.volume_value(), player.loop_value(), player.shuffle_value()),
            (0.0, Loop::None, false)
        );
    }

    #[test]
    fn a_length_of_zero_is_no_length_and_one_artist_text_is_a_list() {
        let mut raw = complete();
        raw.metadata.insert("mpris:length".to_owned(), Prop::Int(0));
        raw.metadata.insert("xesam:artist".to_owned(), text("Solo"));
        let player = PlayerReading::fold(NAME, &raw, None, None, Instant::now());
        assert_eq!(player.length, None);
        assert_eq!(player.artist, ["Solo"]);
        raw.metadata
            .insert("mpris:length".to_owned(), Prop::Double(2_500_000.0));
        assert_eq!(
            PlayerReading::fold(NAME, &raw, None, None, Instant::now()).length,
            Some(2.5)
        );
    }

    #[test]
    fn a_player_that_takes_no_control_can_do_nothing_but_raise() {
        let mut raw = complete();
        raw.player.insert("CanControl".to_owned(), Prop::Bool(false));
        let player = PlayerReading::fold(NAME, &raw, None, None, Instant::now());
        assert!(!player.can_play && !player.can_pause && !player.can_seek && !player.can_go_next);
        assert!(player.can_raise);
    }

    #[test]
    fn a_status_the_library_does_not_know_reads_stopped_and_no_loop() {
        let mut raw = complete();
        raw.player.insert("PlaybackStatus".to_owned(), text("Rewinding"));
        raw.player.insert("LoopStatus".to_owned(), text("Forever"));
        let player = PlayerReading::fold(NAME, &raw, None, None, Instant::now());
        assert_eq!(player.playback, Playback::Stopped);
        assert_eq!(player.loop_state, None);
    }

    #[test]
    fn the_position_runs_while_playing_and_stands_while_paused() {
        let t0 = Instant::now();
        let at = |seconds: u64| t0 + Duration::from_secs(seconds);
        let playing = PlayerReading::fold(NAME, &complete(), Some(10.0), None, t0);
        assert_eq!(playing.position(at(0)), 10.0);
        assert_eq!(playing.position(at(5)), 15.0);
        // The player pauses at 15 s: the clock reads where it stood and stays.
        let mut raw = complete();
        raw.player.insert("PlaybackStatus".to_owned(), text("Paused"));
        let paused = PlayerReading::fold(NAME, &raw, None, Some(&playing), at(5));
        assert_eq!(paused.position(at(5)), 15.0);
        assert_eq!(paused.position(at(60)), 15.0, "a paused player's position stands still");
        // It resumes at 60 s from where it was.
        let resumed = PlayerReading::fold(NAME, &complete(), None, Some(&paused), at(60));
        assert_eq!(resumed.position(at(63)), 18.0);
    }

    #[test]
    fn the_position_follows_the_rate_a_seek_and_the_length() {
        let t0 = Instant::now();
        let at = |seconds: u64| t0 + Duration::from_secs(seconds);
        let mut raw = complete();
        raw.player.insert("Rate".to_owned(), Prop::Double(2.0));
        let fast = PlayerReading::fold(NAME, &raw, Some(0.0), None, t0);
        assert_eq!(fast.position(at(10)), 20.0, "twice the rate moves twice as fast");
        // A rate of zero or less is not a rate: it reads as 1.
        raw.player.insert("Rate".to_owned(), Prop::Double(0.0));
        assert_eq!(PlayerReading::fold(NAME, &raw, Some(0.0), None, t0).clock.rate, 1.0);
        // `Seeked` sets the clock to where the player says, and it runs on from there.
        let seeked = fast.clock.seeked(at(10), 100.0, true);
        assert_eq!(seeked.at(at(10)), 100.0);
        assert_eq!(seeked.at(at(12)), 104.0, "the seek keeps the rate");
        // The position never passes the length, and never goes below 0.
        assert_eq!(fast.position(at(1000)), 200.0);
        assert_eq!(Clock::STILL.seeked(t0, -5.0, false).at(t0), 0.0);
    }

    #[test]
    fn a_position_that_agrees_with_the_clock_leaves_it_alone_and_one_that_does_not_sets_it() {
        let t0 = Instant::now();
        let at = |seconds: u64| t0 + Duration::from_secs(seconds);
        let first = PlayerReading::fold(NAME, &complete(), Some(10.0), None, t0);
        // 10 s on, the player says 20.4: within the drift of the clock's 20, so the clock is the one it was.
        let same = PlayerReading::fold(NAME, &complete(), Some(20.4), Some(&first), at(10));
        assert_eq!(same.clock, first.clock);
        assert!(first.differences(&same).is_empty());
        // 10 s on, the player says 90: it sought without telling.
        let jumped = PlayerReading::fold(NAME, &complete(), Some(90.0), Some(&first), at(10));
        assert_eq!(jumped.position(at(10)), 90.0);
        assert_eq!(first.differences(&jumped), ["position"]);
    }

    #[test]
    fn a_new_track_without_a_position_starts_at_the_beginning() {
        let t0 = Instant::now();
        let at = |seconds: u64| t0 + Duration::from_secs(seconds);
        let first = PlayerReading::fold(NAME, &complete(), Some(100.0), None, t0);
        let mut raw = complete();
        raw.metadata.insert("mpris:trackid".to_owned(), text("/track/2"));
        raw.metadata.insert("xesam:title".to_owned(), text("Next song"));
        let next = PlayerReading::fold(NAME, &raw, None, Some(&first), at(30));
        assert_eq!(next.position(at(30)), 0.0);
        assert_eq!(next.position(at(32)), 2.0);
        assert!(first.track_differs(&next));
        assert_eq!(first.differences(&next), ["title", "position"]);
    }

    #[test]
    fn a_player_reads_its_changed_properties_in_catalog_order() {
        let now = Instant::now();
        let old = PlayerReading::fold(NAME, &complete(), Some(0.0), None, now);
        let mut raw = complete();
        raw.player.insert("PlaybackStatus".to_owned(), text("Paused"));
        raw.player.insert("Volume".to_owned(), Prop::Double(0.5));
        raw.player.insert("Shuffle".to_owned(), Prop::Bool(false));
        raw.metadata.insert("xesam:album".to_owned(), text("Other"));
        let new = PlayerReading::fold(NAME, &raw, Some(0.0), Some(&old), now);
        assert_eq!(
            old.differences(&new),
            ["playback", "album", "position", "volume", "shuffle"]
        );
        assert!(old.track_differs(&new));
        assert!(old.differences(&old.clone()).is_empty());
    }

    /// A reading of `playbacks`, each a player in the order given, as the client would have put them.
    fn players(playbacks: &[Playback]) -> Reading {
        let mut reading = Reading::without(Reason::None);
        for playback in playbacks {
            let mut raw = complete();
            raw.player.insert("PlaybackStatus".to_owned(), text(playback.name()));
            let mut player = PlayerReading::fold(NAME, &raw, None, None, Instant::now());
            player.instance = stamp();
            reading.put(player);
        }
        reading
    }

    fn set_playback(reading: &mut Reading, nth: usize, playback: Playback) {
        let instance = *reading.players.keys().nth(nth).expect("the player");
        let mut player = reading.players[&instance].clone();
        player.playback = playback;
        reading.put(player);
    }

    #[test]
    fn the_active_player_is_the_one_that_last_started_playing() {
        let mut reading = players(&[Playback::Paused, Playback::Paused]);
        let [first, second] = [0, 1].map(|nth| *reading.players.keys().nth(nth).expect("a player"));
        assert_eq!(reading.active(), None, "no player has played");
        set_playback(&mut reading, 0, Playback::Playing);
        assert_eq!(reading.active(), Some(first));
        set_playback(&mut reading, 1, Playback::Playing);
        assert_eq!(reading.active(), Some(second), "the second started later");
        // The second pauses and stays active; the first is still playing.
        set_playback(&mut reading, 1, Playback::Paused);
        assert_eq!(reading.active(), Some(second));
        // The first pauses and plays again: it started playing after the second did.
        set_playback(&mut reading, 0, Playback::Paused);
        set_playback(&mut reading, 0, Playback::Playing);
        assert_eq!(reading.active(), Some(first));
        // It leaves: the one that started before it is active again.
        reading.remove(first);
        assert_eq!(reading.active(), Some(second));
        reading.remove(second);
        assert_eq!(reading.active(), None);
    }

    #[test]
    fn a_player_already_playing_when_found_is_active_and_a_read_that_changes_nothing_keeps_it_so() {
        let mut reading = players(&[Playback::Playing, Playback::Playing]);
        let [first, second] = [0, 1].map(|nth| *reading.players.keys().nth(nth).expect("a player"));
        assert_eq!(reading.active(), Some(second), "found last, so started last");
        // Reading the first again while it plays is not starting it.
        let again = reading.players[&first].clone();
        reading.put(again);
        assert_eq!(reading.active(), Some(second));
    }

    #[test]
    fn each_loop_state_round_trips_through_mprises_text() {
        for state in Loop::ALL {
            assert_eq!(Loop::from_status(state.status()), Some(state));
        }
        assert_eq!(Loop::from_status("track"), Some(Loop::Track));
        assert_eq!(Loop::from_status("Sometimes"), None);
    }

    #[test]
    fn a_number_of_seconds_is_microseconds_and_nan_is_refused() {
        assert_eq!(micros(1.5), Ok(1_500_000));
        assert_eq!(micros(-2.0), Ok(-2_000_000));
        assert_eq!(micros(f64::NAN).map_err(|(code, _)| code), Err("invalid_argument"));
        assert_eq!(micros(f64::INFINITY).map_err(|(code, _)| code), Err("invalid_argument"));
    }
}
