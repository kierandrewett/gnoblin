//! Example 42 run for real from the three languages: the shipped binary serving a shell that reads the services library's `media`, with two
//! fake `org.mpris.MediaPlayer2.*` players on a private session bus (`DBUS_SESSION_BUS_ADDRESS`).
//!
//! What is asserted is what each shell logs and what the fakes record:
//!
//! 1. the shell reads both players: their identity, playback, title and artists, and no active player while neither has played;
//! 2. the first fake starts playing: the shell is told its playback, and it is the active player;
//! 3. `Super+p` plays or pauses the active player: the fake records `PlayPause` and the shell's operation succeeds; `Super+Right` seeks
//!    it 10 seconds: the fake records `Seek(10000000)`;
//! 4. the second fake (paused at 5 s) says it sought to 90 s with `Seeked`: the shell is told its position, 90;
//! 5. the second fake starts playing: it is the active player, and `Super+p` now reaches it and not the first;
//! 6. the first fake's track changes: the shell is told the new track;
//! 7. the script shells are reloaded: the new generation reads both players at once, with their states and the active player (the
//!    library's client kept its connection), and is told the next change;
//! 8. the second fake leaves the bus: the shell is told it left and the first player is active again; then the first leaves too, and no
//!    player is active.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_lite::future::block_on;
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, OwnedVariant, Variant};

use crate::support::native_shell::{
    Gnoblin, Home, KEY_P, KEY_RIGHT, Launch, Typist, services_shells, staged_library_path,
};
use crate::{first_after, save_again, services_script};

const PATH: &str = "/org/mpris/MediaPlayer2";

/// The calls a fake player was made, in order.
type Calls = Arc<Mutex<Vec<String>>>;

/// A fake player's `org.mpris.MediaPlayer2`.
struct FakeRoot {
    identity: String,
    entry: String,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl FakeRoot {
    fn raise(&self) {}

    #[zbus(property)]
    fn identity(&self) -> String {
        self.identity.clone()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        self.entry.clone()
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }
}

/// A fake player's `org.mpris.MediaPlayer2.Player`: it records the calls it is made and serves what the test sets.
struct FakePlayer {
    calls: Calls,
    status: String,
    title: String,
    track: u32,
    artists: Vec<String>,
    /// Microseconds.
    position: i64,
    /// Microseconds; none for a player that gives no `mpris:length`.
    length: Option<i64>,
}

impl FakePlayer {
    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("the calls").push(call.into());
    }
}

fn owned(value: Variant<'_>) -> OwnedVariant {
    OwnedVariant::try_from(value).expect("a value without file descriptors")
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl FakePlayer {
    fn play(&self) {
        self.record("Play");
    }

    fn pause(&self) {
        self.record("Pause");
    }

    fn play_pause(&self) {
        self.record("PlayPause");
    }

    fn stop(&self) {
        self.record("Stop");
    }

    fn next(&self) {
        self.record("Next");
    }

    fn previous(&self) {
        self.record("Previous");
    }

    fn seek(&self, offset: i64) {
        self.record(format!("Seek({offset})"));
    }

    fn set_position(&self, track: ObjectPath<'_>, position: i64) {
        self.record(format!("SetPosition({track},{position})"));
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.status.clone()
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        "None".to_owned()
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        0.5
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        let track = ObjectPath::try_from(format!("/fake/track/{}", self.track)).expect("a path");
        let mut metadata = HashMap::from([
            ("mpris:trackid".to_owned(), owned(Variant::from(track))),
            ("xesam:title".to_owned(), owned(Variant::from(self.title.as_str()))),
            (
                "xesam:artist".to_owned(),
                owned(Variant::from(
                    self.artists.iter().map(String::as_str).collect::<Vec<_>>(),
                )),
            ),
        ]);
        if let Some(length) = self.length {
            metadata.insert("mpris:length".to_owned(), owned(Variant::I64(length)));
        }
        metadata
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.position
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }
}

/// A fake player on the bus: its connection (which leaves the bus when dropped) and the calls it was made.
struct Fake {
    connection: Connection,
    calls: Calls,
}

impl Fake {
    /// `org.mpris.MediaPlayer2.<short>`, paused at `position` seconds in `title` by `artists`.
    fn start(
        bus: &Bus,
        short: &str,
        identity: &str,
        title: &str,
        artists: &[&str],
        position: i64,
        length: Option<i64>,
    ) -> Fake {
        let calls = Calls::default();
        let connection = block_on(
            Builder::address(bus.address())
                .name(format!("org.mpris.MediaPlayer2.{short}"))
                .serve_at(
                    PATH,
                    FakeRoot {
                        identity: identity.to_owned(),
                        entry: short.to_owned(),
                    },
                )
                .serve_at(
                    PATH,
                    FakePlayer {
                        calls: Arc::clone(&calls),
                        status: "Paused".to_owned(),
                        title: title.to_owned(),
                        track: 1,
                        artists: artists.iter().map(|artist| (*artist).to_owned()).collect(),
                        position: position * 1_000_000,
                        length: length.map(|seconds| seconds * 1_000_000),
                    },
                )
                .build(),
        )
        .expect("the fake player serves");
        Fake { connection, calls }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("the calls").clone()
    }

    /// Changes the player and says it did, as a player does: `change` edits it, `tell` sends the `PropertiesChanged` or the signal.
    fn edit(&self, change: impl FnOnce(&mut FakePlayer)) {
        block_on(async {
            let iface = self
                .connection
                .object_server()
                .interface::<_, FakePlayer>(PATH)
                .await
                .expect("the fake's interface");
            change(&mut *iface.get_mut().await);
        });
    }

    /// The player starts playing, and says so.
    fn play(&self) {
        self.edit(|player| "Playing".clone_into(&mut player.status));
        block_on(async {
            let iface = self
                .connection
                .object_server()
                .interface::<_, FakePlayer>(PATH)
                .await
                .expect("the fake's interface");
            iface
                .get()
                .await
                .playback_status_changed(iface.signal_emitter())
                .await
                .expect("the change is sent");
        });
    }

    /// The player moves on to another track, and says so.
    fn next_track(&self, title: &str) {
        self.edit(|player| {
            title.clone_into(&mut player.title);
            player.track += 1;
        });
        block_on(async {
            let iface = self
                .connection
                .object_server()
                .interface::<_, FakePlayer>(PATH)
                .await
                .expect("the fake's interface");
            iface
                .get()
                .await
                .metadata_changed(iface.signal_emitter())
                .await
                .expect("the change is sent");
        });
    }

    /// The player sought to `seconds` and says so (`Seeked`).
    fn seek_to(&self, seconds: i64) {
        self.edit(|player| player.position = seconds * 1_000_000);
        block_on(async {
            let iface = self
                .connection
                .object_server()
                .interface::<_, FakePlayer>(PATH)
                .await
                .expect("the fake's interface");
            FakePlayer::seeked(iface.signal_emitter(), seconds * 1_000_000)
                .await
                .expect("the signal is sent");
        });
    }
}

/// Whether `line` is a `media` line that reads `player` (`identity:playback:title:artists`).
fn reads(line: &str, player: &str) -> bool {
    line.contains(&format!(":{player}")) || line.contains(&format!("={player}")) || line.contains(&format!(",{player}"))
}

/// Waits until the log has `count` lines that contain `marker`: a marker that was logged before must not satisfy a wait for it again.
#[track_caller]
fn wait_count(session: &mut Gnoblin, what: &str, marker: &str, count: usize) {
    session.wait_for(what, |session| {
        session.log().iter().filter(|line| line.text.contains(marker)).count() >= count
    });
}

/// Steps 1 to 6 and 8 of the module's list, with `reload` (step 7) between 6 and 8 for the script shells.
#[track_caller]
fn assert_the_media_keys_drive_the_active_player(
    session: &mut Gnoblin,
    first: Fake,
    second: Fake,
    reload: Option<&dyn Fn()>,
) {
    session.wait_log("the shell read both players", |line| {
        line.contains("media ")
            && line.contains("available=true")
            && reads(line, "Fake A:paused:Alpha One:Ann")
            && reads(line, "Fake B:paused:Beta One:Bob+Bea")
            && line.contains("Fake A=200")
            && line.contains("Fake B=none")
            && line.contains("active=none")
    });

    first.play();
    session.wait_log("the shell was told the first player plays", |line| {
        line.contains("media playback: Fake A playing")
    });
    session.wait_log("the first player is active", |line| {
        line.contains("media active: Fake A")
    });

    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_P);
    session.wait_log("Super+p toggled the active player", |line| {
        line.contains("media toggle: Fake A ok")
    });
    assert_eq!(first.calls(), ["PlayPause"], "the first player was made the call");
    typist.super_plus(KEY_RIGHT);
    session.wait_log("Super+Right sought the active player", |line| {
        line.contains("media seek: Fake A ok")
    });
    assert_eq!(first.calls(), ["PlayPause", "Seek(10000000)"]);
    assert!(
        second.calls().is_empty(),
        "the other player was not touched: {:?}",
        second.calls()
    );

    second.seek_to(90);
    session.wait_log("the shell was told the second player sought", |line| {
        line.contains("media position: Fake B 90")
    });

    second.play();
    session.wait_log("the shell was told the second player plays", |line| {
        line.contains("media playback: Fake B playing")
    });
    session.wait_log("the second player is active", |line| {
        line.contains("media active: Fake B")
    });
    typist.super_plus(KEY_P);
    session.wait_log("Super+p toggled the second player", |line| {
        line.contains("media toggle: Fake B ok")
    });
    assert_eq!(second.calls(), ["PlayPause"]);
    assert_eq!(
        first.calls(),
        ["PlayPause", "Seek(10000000)"],
        "the first player is not the active one now"
    );

    first.next_track("Alpha Two");
    session.wait_log("the shell was told the track changed", |line| {
        line.contains("media track: Fake A Alpha Two by Ann")
    });

    if let Some(reload) = reload {
        let read = first_after(session, "media read:", reload);
        assert!(
            read.contains("available=true")
                && reads(&read, "Fake A:playing:Alpha Two:Ann")
                && reads(&read, "Fake B:playing:Beta One:Bob+Bea")
                && read.contains("Fake A=200")
                && read.contains("Fake B=none")
                && read.contains("active=Fake B"),
            "a reload keeps the library's client, so the new generation reads the players at once: {read}"
        );
        first.next_track("Alpha Three");
        session.wait_log("the new generation was told the next change", |line| {
            line.contains("media track: Fake A Alpha Three by Ann")
        });
    }

    drop(second);
    session.wait_log("the shell was told the second player left", |line| {
        line.contains("media left: Fake B")
    });
    session.wait_log("the service told it was removed", |line| {
        line.contains("media removed: Fake B")
    });
    // The first player became active when it started playing, and is active again now.
    wait_count(session, "the first player is active again", "media active: Fake A", 2);
    drop(first);
    session.wait_log("the shell was told the first player left", |line| {
        line.contains("media removed: Fake A")
    });
    session.wait_log("no player is active", |line| line.contains("media active: none"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

fn fakes(bus: &Bus) -> (Fake, Fake) {
    (
        Fake::start(bus, "fakea", "Fake A", "Alpha One", &["Ann"], 30, Some(200)),
        Fake::start(bus, "fakeb", "Fake B", "Beta One", &["Bob", "Bea"], 5, None),
    )
}

#[test]
fn example_42_a_rust_shell_reads_players_drives_the_active_one_and_hears_them_leave() {
    let bus = Bus::start();
    let (first, second) = fakes(&bus);
    let launch = Launch::compositor(&[])
        .with_arg(services_shells().media.clone())
        .with_env("LD_LIBRARY_PATH", &staged_library_path())
        .with_env("DBUS_SESSION_BUS_ADDRESS", bus.address());
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    assert_the_media_keys_drive_the_active_player(&mut session, first, second, None);
}

/// A script shell of example 42 with the fakes, and a reload of it.
fn script(file: &str) {
    let bus = Bus::start();
    let (first, second) = fakes(&bus);
    let (dir, mut session) = services_script(
        "42-services-media",
        file,
        &[("DBUS_SESSION_BUS_ADDRESS", bus.address())],
    );
    let path = dir.path().join(file);
    assert_the_media_keys_drive_the_active_player(&mut session, first, second, Some(&|| save_again(&path)));
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}

#[test]
fn example_42_a_typescript_shell_drives_the_active_player_across_a_reload_and_hears_players_leave() {
    script("shell.ts");
}

#[test]
fn example_42_a_python_shell_drives_the_active_player_across_a_reload_and_hears_players_leave() {
    script("shell.py");
}
