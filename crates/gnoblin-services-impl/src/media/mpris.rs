//! The client of MPRIS on the session bus.
//!
//! It runs on the library's D-Bus thread, started once for the process, and never on a shell's thread: a generation reads what it last
//! published. It follows every bus name that starts with `org.mpris.MediaPlayer2.` ([`NamespaceNames`], so a player that starts after the
//! shell is read from the moment it appears), subscribes to the players' signals on `/org/mpris/MediaPlayer2` before it lists the names, and
//! then reads each player (`GetAll` of both interfaces, and `Position`) and reads it again whenever it says a property changed
//! (`PropertiesChanged`). `Seeked` sets the player's clock. One loop does it all, with the shell's commands (a control, a write) as a
//! third source of events, so nothing here is shared with the shell's thread but the reading and the channel the commands arrive on.
//!
//! A player that owns its name before it serves its objects cannot be read yet: it is tried again once a second, five times.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use async_io::Timer;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_lite::StreamExt as _;
use futures_lite::future::or;
use zbus::fdo::PropertiesProxy;
use zbus::message::Type;
use zbus::names::InterfaceName;
use zbus::{Connection, MatchRule, MessageStream, Proxy};
use zbus::{ObjectPath, OwnedVariant, Variant};

use super::{MEDIA, MediaCommand, Playback, PlayerCall, PlayerReading, Prop, Props, Raw, Reading, Write, stamp};
use crate::backend::Reason;
use crate::dbus::{NameChange, NamespaceNames};

/// The namespace of a player's bus name, and the name of its root interface (`Raise`, `Identity`, ...).
const NAMESPACE: &str = "org.mpris.MediaPlayer2";

/// The interface of the player proper (`Play`, `Metadata`, `Position`, ...).
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// Where every player serves both.
const PATH: &str = "/org/mpris/MediaPlayer2";

/// How long a call on a player may take before the operation fails with `timed_out`, and a read before it is given up.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a player that cannot be read yet waits for its next try, and how many tries it has.
const RETRY: Duration = Duration::from_secs(1);
const RETRIES: u32 = 5;

/// What the shell's commands arrive on: set while the client is connected.
static SENDER: Mutex<Option<UnboundedSender<MediaCommand>>> = Mutex::new(None);

fn sender() -> MutexGuard<'static, Option<UnboundedSender<MediaCommand>>> {
    // A panic while the lock was held left a sender that is whole (it is replaced in one assignment), so it is still used.
    SENDER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `command` to the client; gives it back when the client is not connected.
pub(super) fn send(command: MediaCommand) -> Result<(), MediaCommand> {
    match &*sender() {
        Some(sender) => sender.unbounded_send(command).map_err(|error| error.into_inner()),
        None => Err(command),
    }
}

/// Starts the D-Bus thread, which follows the players for the rest of the process and publishes into [`MEDIA`].
pub(super) fn start() {
    crate::dbus::start("gnoblin-services-mpris", follow, |error| {
        MEDIA.publish(Reading::without(Reason::NoBus(error)));
    });
}

/// Connects to the session bus and follows the players for as long as the connection lives.
async fn follow() {
    let error = crate::dbus::ended(watch(), "the session bus closed the connection").await;
    *sender() = None;
    MEDIA.publish(Reading::without(Reason::NoBus(error)));
}

/// A player the client follows: its instance, the bus name a shell knows it by and the connection that owns the name.
#[derive(Clone)]
struct FollowedPlayer {
    instance: u64,
    name: String,
    owner: String,
    /// How many times reading it failed.
    tries: u32,
}

/// The players the client follows.
#[derive(Default)]
struct Players {
    /// Read at least once: in the reading.
    live: Vec<FollowedPlayer>,
    /// Not readable yet.
    pending: Vec<FollowedPlayer>,
}

impl Players {
    /// The name `name` is owned by `owner`: reads the player, unless the client follows it already.
    async fn found(&mut self, connection: &Connection, name: String, owner: String) {
        if self
            .live
            .iter()
            .chain(&self.pending)
            .any(|tracked| tracked.name == name && tracked.owner == owner)
        {
            return;
        }
        let tracked = FollowedPlayer {
            instance: stamp(),
            name,
            owner,
            tries: 0,
        };
        self.add(connection, tracked).await;
    }

    /// The players the names own when the client starts. They are all read before any is put in the reading, and the service turns
    /// available in the same step, so a shell that is told it is available finds the players that were there.
    async fn first(&mut self, connection: &Connection, owned: Vec<(String, String)>) {
        let mut read_all = Vec::new();
        for (name, owner) in owned {
            let mut tracked = FollowedPlayer {
                instance: stamp(),
                name,
                owner,
                tries: 0,
            };
            match read(connection, &tracked.owner).await {
                Ok(read) => read_all.push((tracked, read)),
                Err(_) => {
                    tracked.tries = 1;
                    self.pending.push(tracked);
                }
            }
        }
        let now = Instant::now();
        MEDIA.modify(|reading| {
            reading.reason = Reason::None;
            for (tracked, (raw, position)) in &read_all {
                fold_into(reading, tracked, raw, *position, now);
            }
        });
        self.live.extend(read_all.into_iter().map(|(tracked, _)| tracked));
    }

    async fn add(&mut self, connection: &Connection, mut tracked: FollowedPlayer) {
        match refresh(connection, &tracked).await {
            Ok(()) => self.live.push(tracked),
            Err(_) if tracked.tries < RETRIES => {
                tracked.tries += 1;
                self.pending.push(tracked);
            }
            Err(_) => {}
        }
    }

    /// Reads the players that could not be read yet again.
    async fn retry(&mut self, connection: &Connection) {
        for tracked in std::mem::take(&mut self.pending) {
            self.add(connection, tracked).await;
        }
    }

    /// The name `name` has no owner any more: its player leaves the reading.
    fn lost(&mut self, name: &str) {
        self.pending.retain(|tracked| tracked.name != name);
        let (gone, live): (Vec<_>, Vec<_>) = std::mem::take(&mut self.live)
            .into_iter()
            .partition(|tracked| tracked.name == name);
        self.live = live;
        if !gone.is_empty() {
            MEDIA.modify(|reading| {
                for tracked in &gone {
                    reading.remove(tracked.instance);
                }
            });
        }
    }

    fn owned_by(&self, owner: &str) -> Option<FollowedPlayer> {
        self.live.iter().find(|tracked| tracked.owner == owner).cloned()
    }

    fn instance(&self, instance: u64) -> Option<FollowedPlayer> {
        self.live.iter().find(|tracked| tracked.instance == instance).cloned()
    }
}

/// What the loop waits for.
enum MprisEvent {
    /// A name of the namespace changed hands.
    Name(NameChange),
    /// A player signalled.
    Signal(zbus::Message),
    /// The shell asked for something.
    Command(MediaCommand),
    /// A player that could not be read is due to be tried again.
    Retry,
    /// A stream ended: the connection is gone.
    Ended,
}

/// The first of the events there is. `retrying` says some player waits to be tried again.
async fn next_event(
    names: &mut NamespaceNames,
    signals: &mut MessageStream,
    commands: &mut UnboundedReceiver<MediaCommand>,
    retrying: bool,
) -> MprisEvent {
    let name = async { names.next().await.map_or(MprisEvent::Ended, MprisEvent::Name) };
    let signal = async {
        loop {
            match signals.next().await {
                Some(Ok(message)) => return MprisEvent::Signal(message),
                Some(Err(_)) => {}
                None => return MprisEvent::Ended,
            }
        }
    };
    let command = async { commands.next().await.map_or(MprisEvent::Ended, MprisEvent::Command) };
    let retry = async {
        if retrying {
            Timer::after(RETRY).await;
            MprisEvent::Retry
        } else {
            std::future::pending().await
        }
    };
    or(or(name, signal), or(command, retry)).await
}

async fn watch() -> zbus::Result<()> {
    let connection = Connection::session().await?;
    // Both subscriptions come before the names are listed, so no change between the two is missed.
    let rule = MatchRule::builder().msg_type(Type::Signal).path(PATH).build()?;
    let mut signals = MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut names = NamespaceNames::follow(&connection, NAMESPACE).await?;
    let (commands_in, mut commands) = unbounded();
    let mut players = Players::default();
    players.first(&connection, names.owned().await?).await;
    *sender() = Some(commands_in);
    loop {
        match next_event(&mut names, &mut signals, &mut commands, !players.pending.is_empty()).await {
            MprisEvent::Name(change) => {
                if change.old.is_some() {
                    players.lost(&change.name);
                }
                if let Some(owner) = change.new {
                    players.found(&connection, change.name, owner).await;
                }
            }
            MprisEvent::Signal(message) => signalled(&connection, &players, &message).await,
            MprisEvent::Command(command) => commanded(&connection, &players, command).await,
            MprisEvent::Retry => players.retry(&connection).await,
            MprisEvent::Ended => return Ok(()),
        }
    }
}

/// A player signalled: `Seeked` sets its clock, and a change of a property reads it again.
async fn signalled(connection: &Connection, players: &Players, message: &zbus::Message) {
    let header = message.header();
    let Some(tracked) = header.sender().and_then(|sender| players.owned_by(sender.as_str())) else {
        return;
    };
    match header.member().map(|member| member.as_str()) {
        Some("Seeked") => {
            if let Ok(micros) = message.body().deserialize::<i64>() {
                let now = Instant::now();
                MEDIA.modify(|reading| {
                    if let Some(player) = reading.players.get_mut(&tracked.instance) {
                        let playing = player.playback == Playback::Playing;
                        player.clock = player.clock.seeked(now, micros as f64 / 1_000_000.0, playing);
                    }
                });
            }
        }
        Some("PropertiesChanged") => {
            let _ = refresh(connection, &tracked).await;
        }
        _ => {}
    }
}

/// The shell asked for a control or a write.
async fn commanded(connection: &Connection, players: &Players, command: MediaCommand) {
    match command {
        MediaCommand::Call { instance, call, reply } => {
            let outcome = match players.instance(instance) {
                None => Err(("not_found", "the player has left the session bus".to_owned())),
                Some(tracked) => match perform(connection, &tracked, &call).await {
                    Ok(()) => Ok(()),
                    Err(error) => Err(failure(&tracked.name, &error)),
                },
            };
            reply.settle(outcome);
        }
        MediaCommand::Set { instance, write } => {
            if let Some(tracked) = players.instance(instance) {
                let _ = set(connection, &tracked, write).await;
                // Whether the player took the write or ignored it, the reading is what the player says.
                let _ = refresh(connection, &tracked).await;
            }
        }
    }
}

/// Bounds a call on a player: it fails as a timeout when the player does not answer.
async fn within<T, E: Into<zbus::Error>>(call: impl Future<Output = Result<T, E>>) -> zbus::Result<T> {
    or(async { call.await.map_err(Into::into) }, async {
        Timer::after(CALL_TIMEOUT).await;
        Err(zbus::Error::InputOutput(Arc::new(io::Error::from(
            io::ErrorKind::TimedOut,
        ))))
    })
    .await
}

/// The proxy of a player's properties.
async fn properties(connection: &Connection, owner: &str) -> zbus::Result<PropertiesProxy<'static>> {
    PropertiesProxy::builder(connection)
        .destination(owner.to_owned())
        .path(PATH)
        .build()
        .await
}

/// Reads the player and puts what it says in the reading.
async fn refresh(connection: &Connection, tracked: &FollowedPlayer) -> zbus::Result<()> {
    let (raw, position) = read(connection, &tracked.owner).await?;
    let now = Instant::now();
    MEDIA.modify(|reading| fold_into(reading, tracked, &raw, position, now));
    Ok(())
}

/// Puts what a read of `tracked` says in `reading`.
fn fold_into(reading: &mut Reading, tracked: &FollowedPlayer, raw: &Raw, position: Option<f64>, now: Instant) {
    let mut player = PlayerReading::fold(
        &tracked.name,
        raw,
        position,
        reading.players.get(&tracked.instance),
        now,
    );
    player.instance = tracked.instance;
    reading.put(player);
}

/// Every property of both interfaces of the player owned by `owner`, its metadata, and its position in seconds when it answers one (a
/// player is free to refuse `Position`).
async fn read(connection: &Connection, owner: &str) -> zbus::Result<(Raw, Option<f64>)> {
    let proxy = properties(connection, owner).await?;
    let root = within(proxy.get_all(InterfaceName::from_static_str_unchecked(NAMESPACE))).await?;
    let mut player = within(proxy.get_all(InterfaceName::from_static_str_unchecked(PLAYER))).await?;
    let position = within(proxy.get(InterfaceName::from_static_str_unchecked(PLAYER), "Position"))
        .await
        .ok()
        .and_then(|value| match prop_of(&value) {
            Some(Prop::Int(micros)) => Some(micros as f64 / 1_000_000.0),
            _ => None,
        });
    let metadata = player
        .remove("Metadata")
        .map(|value| metadata_of(&value))
        .unwrap_or_default();
    let props = |values: std::collections::HashMap<String, OwnedVariant>| -> Props {
        values
            .into_iter()
            .filter_map(|(name, value)| prop_of(&value).map(|prop| (name, prop)))
            .collect()
    };
    Ok((
        Raw {
            root: props(root),
            player: props(player),
            metadata,
        },
        position,
    ))
}

/// The entries of a `Metadata` dictionary that are of a kind the fold reads.
fn metadata_of(value: &Variant<'_>) -> Props {
    let Variant::Dict(dict) = value else {
        return Props::new();
    };
    dict.iter()
        .filter_map(|(key, value)| match (key, prop_of(value)) {
            (Variant::Str(key), Some(prop)) => Some((key.to_string(), prop)),
            _ => None,
        })
        .collect()
}

/// A property's value, when it is of a kind the fold reads: a number (a length may be an `x`, a `t` or a `d`), a boolean, a text (an
/// object path reads as its text) or a list of texts.
fn prop_of(value: &Variant<'_>) -> Option<Prop> {
    match value {
        Variant::Bool(value) => Some(Prop::Bool(*value)),
        Variant::F64(value) => Some(Prop::Double(*value)),
        Variant::I64(value) => Some(Prop::Int(*value)),
        Variant::U64(value) => i64::try_from(*value).ok().map(Prop::Int),
        Variant::I32(value) => Some(Prop::Int(i64::from(*value))),
        Variant::U32(value) => Some(Prop::Int(i64::from(*value))),
        Variant::I16(value) => Some(Prop::Int(i64::from(*value))),
        Variant::U16(value) => Some(Prop::Int(i64::from(*value))),
        Variant::U8(value) => Some(Prop::Int(i64::from(*value))),
        Variant::Str(text) => Some(Prop::Text(text.to_string())),
        Variant::ObjectPath(path) => Some(Prop::Text(path.to_string())),
        Variant::Array(items) => items
            .iter()
            .map(|item| match prop_of(item) {
                Some(Prop::Text(text)) => Some(text),
                _ => None,
            })
            .collect::<Option<Vec<String>>>()
            .map(Prop::Texts),
        Variant::Variant(inner) => prop_of(inner),
        _ => None,
    }
}

/// Makes `call` on the player: its D-Bus method returned, or the error it answered with.
async fn perform(connection: &Connection, tracked: &FollowedPlayer, call: &PlayerCall) -> zbus::Result<()> {
    let (interface, member) = match call {
        PlayerCall::Raise => (NAMESPACE, "Raise"),
        PlayerCall::Play => (PLAYER, "Play"),
        PlayerCall::Pause => (PLAYER, "Pause"),
        PlayerCall::PlayPause => (PLAYER, "PlayPause"),
        PlayerCall::Stop => (PLAYER, "Stop"),
        PlayerCall::Next => (PLAYER, "Next"),
        PlayerCall::Previous => (PLAYER, "Previous"),
        PlayerCall::Seek(_) => (PLAYER, "Seek"),
        PlayerCall::SetPosition { .. } => (PLAYER, "SetPosition"),
    };
    let proxy = Proxy::new(connection, tracked.owner.as_str(), PATH, interface).await?;
    match call {
        PlayerCall::Seek(micros) => within(proxy.call::<_, _, ()>(member, &(*micros,))).await,
        PlayerCall::SetPosition { track, micros } => {
            let track = ObjectPath::try_from(track.as_str())?;
            within(proxy.call::<_, _, ()>(member, &(track, *micros))).await
        }
        _ => within(proxy.call::<_, _, ()>(member, &())).await,
    }
}

/// Writes a property of the player.
async fn set(connection: &Connection, tracked: &FollowedPlayer, write: Write) -> zbus::Result<()> {
    let (name, value) = match write {
        Write::Volume(volume) => ("Volume", Variant::F64(volume)),
        Write::Loop(state) => ("LoopStatus", Variant::from(state.status())),
        Write::Shuffle(shuffle) => ("Shuffle", Variant::Bool(shuffle)),
    };
    let proxy = properties(connection, &tracked.owner).await?;
    within(proxy.set(InterfaceName::from_static_str_unchecked(PLAYER), name, &value)).await
}

/// The code an operation fails with for the D-Bus error named `name`.
fn code_of(name: &str) -> &'static str {
    match name {
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner"
        | "org.freedesktop.DBus.Error.UnknownObject" => "not_found",
        "org.freedesktop.DBus.Error.UnknownMethod" | "org.freedesktop.DBus.Error.NotSupported" => "unsupported",
        "org.freedesktop.DBus.Error.InvalidArgs" => "invalid_argument",
        "org.freedesktop.DBus.Error.AccessDenied" => "denied",
        "org.freedesktop.DBus.Error.NoReply"
        | "org.freedesktop.DBus.Error.Timeout"
        | "org.freedesktop.DBus.Error.TimedOut" => "timed_out",
        _ => "unavailable",
    }
}

/// How a call on the player `name` failed, as an operation's failure: the code, and words that name the player and give its own error.
fn failure(name: &str, error: &zbus::Error) -> (&'static str, String) {
    match error {
        zbus::Error::MethodError(error_name, description, _) => (
            code_of(error_name.as_str()),
            match description {
                Some(description) => format!("{name} answered {error_name}: {description}"),
                None => format!("{name} answered {error_name}"),
            },
        ),
        zbus::Error::InputOutput(error) if error.kind() == io::ErrorKind::TimedOut => (
            "timed_out",
            format!("{name} did not answer within {} seconds", CALL_TIMEOUT.as_secs()),
        ),
        error => ("unavailable", format!("the call to {name} failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::Dict;

    use super::*;

    #[test]
    fn a_property_reads_as_the_kind_the_fold_wants() {
        assert_eq!(prop_of(&Variant::Bool(true)), Some(Prop::Bool(true)));
        assert_eq!(prop_of(&Variant::F64(0.5)), Some(Prop::Double(0.5)));
        assert_eq!(prop_of(&Variant::I64(-3)), Some(Prop::Int(-3)));
        assert_eq!(prop_of(&Variant::U64(7)), Some(Prop::Int(7)));
        assert_eq!(prop_of(&Variant::U64(u64::MAX)), None, "a number past i64 is no length");
        assert_eq!(prop_of(&Variant::U32(9)), Some(Prop::Int(9)));
        assert_eq!(prop_of(&Variant::from("text")), Some(Prop::Text("text".to_owned())));
        let path = ObjectPath::try_from("/org/mpris/MediaPlayer2/track/1").expect("a path");
        assert_eq!(
            prop_of(&Variant::from(path)),
            Some(Prop::Text("/org/mpris/MediaPlayer2/track/1".to_owned()))
        );
        assert_eq!(
            prop_of(&Variant::from(vec!["a", "b"])),
            Some(Prop::Texts(vec!["a".to_owned(), "b".to_owned()]))
        );
        assert_eq!(
            prop_of(&Variant::from(Vec::<&str>::new())),
            Some(Prop::Texts(Vec::new()))
        );
        assert_eq!(
            prop_of(&Variant::from(vec![1_i64, 2])),
            None,
            "a list that is not of texts"
        );
        assert_eq!(
            prop_of(&Variant::Variant(Box::new(Variant::Bool(false)))),
            Some(Prop::Bool(false)),
            "a variant reads as what it holds"
        );
    }

    #[test]
    fn metadata_keeps_the_entries_the_fold_reads_and_drops_the_rest() {
        let mut entries: HashMap<String, Variant<'_>> = HashMap::new();
        entries.insert(
            "xesam:title".to_owned(),
            Variant::Variant(Box::new(Variant::from("Song"))),
        );
        entries.insert(
            "mpris:length".to_owned(),
            Variant::Variant(Box::new(Variant::I64(1_000_000))),
        );
        entries.insert(
            "xesam:artist".to_owned(),
            Variant::Variant(Box::new(Variant::from(vec!["A"]))),
        );
        entries.insert(
            "xesam:odd".to_owned(),
            Variant::Variant(Box::new(Variant::from(vec![1_i64]))),
        );
        let metadata = metadata_of(&Variant::Dict(Dict::from(entries)));
        assert_eq!(metadata.len(), 3);
        assert_eq!(metadata["xesam:title"], Prop::Text("Song".to_owned()));
        assert_eq!(metadata["mpris:length"], Prop::Int(1_000_000));
        assert_eq!(metadata["xesam:artist"], Prop::Texts(vec!["A".to_owned()]));
        assert!(
            metadata_of(&Variant::Bool(true)).is_empty(),
            "a metadata that is no dictionary has no entries"
        );
    }

    #[test]
    fn each_dbus_error_a_player_answers_maps_to_the_code_the_catalog_documents() {
        for (name, code) in [
            ("org.freedesktop.DBus.Error.ServiceUnknown", "not_found"),
            ("org.freedesktop.DBus.Error.NameHasNoOwner", "not_found"),
            ("org.freedesktop.DBus.Error.UnknownObject", "not_found"),
            ("org.freedesktop.DBus.Error.UnknownMethod", "unsupported"),
            ("org.freedesktop.DBus.Error.InvalidArgs", "invalid_argument"),
            ("org.freedesktop.DBus.Error.AccessDenied", "denied"),
            ("org.freedesktop.DBus.Error.NoReply", "timed_out"),
            ("org.example.Error.Anything", "unavailable"),
        ] {
            assert_eq!(code_of(name), code, "{name}");
        }
    }

    #[test]
    fn a_call_that_timed_out_fails_as_a_timeout_naming_the_player() {
        let timed_out = zbus::Error::InputOutput(Arc::new(io::Error::from(io::ErrorKind::TimedOut)));
        let (code, words) = failure("org.mpris.MediaPlayer2.vlc", &timed_out);
        assert_eq!(code, "timed_out");
        assert!(
            words.contains("org.mpris.MediaPlayer2.vlc") && words.contains("3 seconds"),
            "{words}"
        );
        let (code, words) = failure("p", &zbus::Error::Failure("boom".to_owned()));
        assert_eq!(code, "unavailable");
        assert!(words.contains("boom"), "{words}");
    }
}
