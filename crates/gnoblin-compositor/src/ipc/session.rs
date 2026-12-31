//! The object graph, fed from the session's own snapshot.
//!
//! Design/rust-compositor.md, "One IPC": the compositor keeps the live object
//! graph, publishes property diffs and signals with revisions rather than whole
//! snapshots, and every IPC client reads that one graph. This module is the bridge
//! from the engine to it: [`SessionSnapshot`] in, property diffs out.
//!
//! There is one description of the window state and this module does not add a
//! second: the snapshot is what the Wayland engine publishes for every reader, and
//! the graph is a projection of it. A window the wm lost becomes `closed`, a window
//! it gained is created with all its properties at once, and nothing between two
//! snapshots can be invented.
//!
//! The plugin's tree has its own `window` nodes, which the composer (`gnoblin_backend::render::compose`) writes on the
//! compositor thread from the engine's window table and publishes as tree changes. That is another schema namespace
//! (`tree`, not this graph's) with other members (a node, a decoration, a presentation stamp; no pid, icon or tag), so
//! the graph is not fed from those changes; both take their names from the schema catalog, and both publish only
//! what changed.
//!
//! Because the snapshots are whole state and the diff is computed against the last
//! published one, a coalesced wake-up is correct: missing the *event* only means
//! reading the newest state, never losing a change.
//!
//! # Failure modes first
//!
//! 1. **A window object outlives its surface.** A window the snapshot no longer has
//!    is closed once, its identity is never reused and its pending operations finish
//!    with `object-gone`: `a_window_that_disappears_closes_its_object`.
//! 2. **A diff is published for a value that did not change.** Only real changes
//!    become observations, so a subscriber is not woken by a snapshot that repeated
//!    itself: `an_unchanged_snapshot_publishes_nothing`.
//! 3. **A window opens without all of its properties.** Creation is atomic and takes
//!    every declared property, so a subscriber never sees a half-built window, and a
//!    schema that gained a required property fails here rather than silently
//!    publishing nothing: `a_new_window_carries_every_declared_property`.
//! 4. **A publication writes a property the schema does not declare.** The graph refuses
//!    it, so a slot the plan gained without a matching schema property fails here rather
//!    than publishing nothing: see [`SessionSync::publish_session`].
//! 5. **The session object is created without the version it serves.** The version
//!    is the schema's namespace version, which is the IPC version, and a graph that
//!    refused it is a `ModelError` rather than a session that claims nothing:
//!    `the_session_object_names_the_version_this_process_serves`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gnoblin_model::{Fields, Filter, Graph, ModelError, ObjectId, Observation, Subscription, TypeKey, Value};
use gnoblin_schema::Catalog;
use gnoblin_types::{OutputId, Rect, Version, WindowId, WorkspaceId};
use gnoblin_wayland::{
    LockState, ObservedOutput, ObservedSeat, ObservedWindow, ObservedWorkspace, PointerOwner, SessionSnapshot,
    lock_state_name,
};

use crate::log;

/// The property and member names this module writes, as the schema spells them.
///
/// They are constants rather than literals because a rename in the schema must be a
/// compile-time change here, not a `set` that fails on every window.
mod member {
    /// The `session` object's version property.
    pub const VERSION: &str = "version";
    /// The `session` object's backend property.
    pub const BACKEND: &str = "backend";
    /// The `session` object's configuration file property.
    pub const CONFIG_FILE: &str = "config_file";
    /// The `session` object's ready signal.
    pub const READY: &str = "ready";
    /// The `session` object's bell signal.
    pub const BELL: &str = "bell";
    /// The bell signal's field: how many times the bell has rung.
    pub const COUNT: &str = "count";
    /// The `session` object's reload_requested signal.
    pub const RELOAD_REQUESTED: &str = "reload_requested";
    /// The reload signal's field: which request this is, counted by the compositor.
    pub const GENERATION: &str = "generation";
    /// The `window` object's menu_requested signal, and its fields.
    pub const MENU_REQUESTED: &str = "menu_requested";
    /// The menu signal's source field: client, keyboard or extension.
    pub const SOURCE: &str = "source";
    /// The menu signal's seat field.
    pub const SEAT: &str = "seat";
    /// The `window` object's identity.
    pub const ID: &str = "id";
    /// The `window` object's title property.
    pub const TITLE: &str = "title";
    /// The `window` object's app_id property.
    pub const APP_ID: &str = "app_id";
    /// The `window` object's pid property: the client's process, or 0 when unknown.
    pub const PID: &str = "pid";
    /// The `window` object's focused property.
    pub const FOCUSED: &str = "focused";
    /// The `window` object's x property.
    pub const X: &str = "x";
    /// The `window` object's y property.
    pub const Y: &str = "y";
    /// The `window` object's width property.
    pub const WIDTH: &str = "width";
    /// The `window` object's height property.
    pub const HEIGHT: &str = "height";
    /// The `window` object's icon property.
    pub const ICON: &str = "icon";
    /// The `window` object's tag property.
    pub const TAG: &str = "tag";
    /// The `window` object's modal property.
    pub const MODAL: &str = "modal";
    /// The `window` object's unresponsive property.
    pub const UNRESPONSIVE: &str = "unresponsive";
    /// The `window` object's buffer_scale property.
    pub const BUFFER_SCALE: &str = "buffer_scale";
    /// The `window` object's xwayland property.
    pub const XWAYLAND: &str = "xwayland";
    /// The `window` object's commit_rate property.
    pub const COMMIT_RATE: &str = "commit_rate";
    /// The `session` object's window_count property.
    pub const WINDOW_COUNT: &str = "window_count";
    /// The `session` object's client_count property.
    pub const CLIENT_COUNT: &str = "client_count";
    /// The `session` object's layer_surface_count property.
    pub const LAYER_SURFACE_COUNT: &str = "layer_surface_count";
    /// The `session` object's popup_count property.
    pub const POPUP_COUNT: &str = "popup_count";
    /// The name of an `output` object, as the compositor reports it, and of a `workspace` object, as the desktop shows it.
    pub const NAME: &str = "name";
    /// The `workspace` object's desktop_id property: the id the desktop knows the workspace by.
    pub const DESKTOP_ID: &str = "desktop_id";
    /// The `workspace` object's output property: the connector of the output that shows it.
    pub const OUTPUT: &str = "output";
    /// The `workspace` object's active property.
    pub const ACTIVE: &str = "active";
    /// The `idle` object's idle_ms property: milliseconds since the last input event.
    pub const IDLE_MS: &str = "idle_ms";
    /// The `idle` object's inhibitors property: how many holds keep the session awake.
    pub const INHIBITORS: &str = "inhibitors";
    /// The `input_devices` object's devices property: the device each per-device entry in force names.
    pub const DEVICES: &str = "devices";
    /// The `plugin_host` object's turn_max_ms property: the longest turn of the plugin thread in the last second.
    pub const TURN_MAX_MS: &str = "turn_max_ms";
    /// The `plugin_host` object's turn_max_plugin property: the plugin that took it.
    pub const TURN_MAX_PLUGIN: &str = "turn_max_plugin";
    /// The `plugin_host` object's strikes property: one `name:count` item per plugin.
    pub const STRIKES: &str = "strikes";
    /// The `seat` object's pointer_output property: the connector of the output the pointer is on.
    pub const POINTER_OUTPUT: &str = "pointer_output";
    /// The `seat` object's pointer_x property.
    pub const POINTER_X: &str = "pointer_x";
    /// The `seat` object's pointer_y property.
    pub const POINTER_Y: &str = "pointer_y";
    /// The `seat` object's pointer_surface property: what the pointer is over.
    pub const POINTER_SURFACE: &str = "pointer_surface";
    /// The `seat` object's pointer_owner_kind property: `plugin`, `client` or `none`.
    pub const POINTER_OWNER_KIND: &str = "pointer_owner_kind";
    /// The `seat` object's pointer_owner property: the owner's name.
    pub const POINTER_OWNER: &str = "pointer_owner";
    /// The `seat` object's keyboard_layout property.
    pub const KEYBOARD_LAYOUT: &str = "keyboard_layout";
    /// The `seat` object's modifiers property.
    pub const MODIFIERS: &str = "modifiers";
    /// The `session` object's lock_state property: the lock's state as a name.
    pub const LOCK_STATE: &str = "lock_state";
    /// The `session` object's lock_available property: whether a lock state has been published.
    pub const LOCK_AVAILABLE: &str = "lock_available";
    /// The `session` object's lock_revision property: how many lock state changes were published.
    pub const LOCK_REVISION: &str = "lock_revision";
    /// The `session` object's x11_display property: the X server's `DISPLAY` once it is ready, empty before.
    pub const X11_DISPLAY: &str = "x11_display";
    /// The `session` object's x11_pending property: whether an X server is starting and its display is still to come.
    pub const X11_PENDING: &str = "x11_pending";
    /// The `session` object's keyring_enabled property: whether Gnoblin's keyring serves the session.
    pub const KEYRING_ENABLED: &str = "keyring_enabled";
    /// The `session` object's lock_state_changed signal, sent once per change of lock state.
    pub const LOCK_STATE_CHANGED: &str = "lock_state_changed";
    /// The lock_state_changed signal's state field: the new lock state's name.
    pub const STATE: &str = "state";
    /// The lock_state_changed signal's revision field: the revision the change published.
    pub const REVISION: &str = "revision";
    /// The `session` object's before_sleep signal: logind said the machine is about to sleep.
    pub const BEFORE_SLEEP: &str = "before_sleep";
    /// The `session` object's after_sleep signal: logind said the machine has woken.
    pub const AFTER_SLEEP: &str = "after_sleep";
    /// The `session` object's lock_requested signal: logind asked for this session to be locked.
    pub const LOCK_REQUESTED: &str = "lock_requested";
    /// The `session` object's unlock_requested signal: logind asked for this session to be unlocked.
    pub const UNLOCK_REQUESTED: &str = "unlock_requested";
}

/// What logind said that the services role relays to plugins as a signal of the `session` object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relayed {
    /// `PrepareForSleep(true)`: `before_sleep`.
    BeforeSleep,
    /// `PrepareForSleep(false)`: `after_sleep`.
    AfterSleep,
    /// The session's `Lock`: `lock_requested`.
    LockRequested,
    /// The session's `Unlock`: `unlock_requested`.
    UnlockRequested,
}

impl Relayed {
    /// The signal's schema name.
    const fn signal(self) -> &'static str {
        match self {
            Relayed::BeforeSleep => member::BEFORE_SLEEP,
            Relayed::AfterSleep => member::AFTER_SLEEP,
            Relayed::LockRequested => member::LOCK_REQUESTED,
            Relayed::UnlockRequested => member::UNLOCK_REQUESTED,
        }
    }
}

/// What the graph last published for one workspace.
#[derive(Clone, Debug, PartialEq)]
struct PublishedWorkspace {
    /// The `workspace` object's identity.
    object: ObjectId,
    /// The property values last published for this workspace, keyed by schema name.
    fields: Fields,
}

/// What the graph last published for one output.
#[derive(Clone, Debug, PartialEq)]
struct PublishedOutput {
    /// The `output` object's identity.
    object: ObjectId,
    /// Connector name the backend reports for this output.
    name: String,
    /// The property values last published for this output, keyed by schema name.
    fields: Fields,
}

/// The window figures the compositor measures rather than the window's client tells: its `buffer_scale`, `xwayland` and `commit_rate`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WindowFigures {
    buffer_scale: f64,
    xwayland: bool,
    commit_rate: f64,
}

impl WindowFigures {
    fn of(window: &ObservedWindow) -> Self {
        Self {
            buffer_scale: window.buffer_scale,
            xwayland: window.xwayland,
            commit_rate: window.commit_rate,
        }
    }

    /// The properties as the `window` object declares them.
    fn fields(self) -> [(&'static str, Value); 3] {
        [
            (member::BUFFER_SCALE, Value::Double(self.buffer_scale)),
            (member::XWAYLAND, Value::Bool(self.xwayland)),
            (member::COMMIT_RATE, Value::Double(self.commit_rate)),
        ]
    }
}

/// What the graph last published for one window.
#[derive(Clone, Debug, PartialEq)]
struct PublishedWindow {
    /// The measured figures last published for this window.
    figures: WindowFigures,
    /// The `window` object's identity.
    object: ObjectId,
    /// Title last published for this window.
    title: String,
    /// App id last published for this window.
    app_id: String,
    /// Pid last published for this window, `None` when the compositor could not name it.
    pid: Option<u32>,
    /// Whether the window held focus in the last published snapshot.
    focused: bool,
    /// Icon name last published for this window.
    icon: String,
    /// Tag last published for this window.
    tag: String,
    /// Whether the window was modal in the last published snapshot.
    modal: bool,
    /// Whether the window was unresponsive in the last published snapshot.
    unresponsive: bool,
    /// Geometry last published for this window, in the compositor's logical coordinates.
    geometry: Rect,
}

/// The `seat` object's properties for `seat`. `plugin` names the plugin that owns the node under the pointer when one does.
fn seat_fields(seat: &ObservedSeat, plugin: String) -> Fields {
    let (kind, owner) = match &seat.owner {
        PointerOwner::None => ("none", String::new()),
        PointerOwner::Client(name) => ("client", name.clone()),
        PointerOwner::Plugin(_) => ("plugin", plugin),
    };
    Fields::from([
        (
            member::POINTER_OUTPUT.to_owned(),
            Value::Text(seat.pointer_output.clone()),
        ),
        (member::POINTER_X.to_owned(), Value::Double(seat.pointer_x)),
        (member::POINTER_Y.to_owned(), Value::Double(seat.pointer_y)),
        (
            member::POINTER_SURFACE.to_owned(),
            Value::Text(seat.surface.name().to_owned()),
        ),
        (member::POINTER_OWNER_KIND.to_owned(), Value::Text(kind.to_owned())),
        (member::POINTER_OWNER.to_owned(), Value::Text(owner)),
        (member::KEYBOARD_LAYOUT.to_owned(), Value::Text(seat.layout.clone())),
        (
            member::MODIFIERS.to_owned(),
            Value::List(
                seat.modifiers
                    .iter()
                    .map(|name| Value::Text((*name).to_owned()))
                    .collect(),
            ),
        ),
    ])
}

/// The live object graph of one compositor process.
#[derive(Debug)]
pub struct SessionSync {
    /// The graph the snapshot is applied to. Every write goes through it, so every write
    /// yields a diff that subscribers see.
    graph: Graph,
    /// The `session` object, which carries the slot properties and the schema version.
    session: ObjectId,
    /// The `idle` object, whose idle_ms and inhibitors properties `apply` writes from the snapshot.
    idle: ObjectId,
    /// The `settings` object, which `publish_settings` writes from the configuration.
    settings: ObjectId,
    /// The `input_devices` object, whose devices property `publish_device_entries` writes.
    input_devices: ObjectId,
    /// The `plugin_host` object, which `publish_plugin_host` writes from the plugin thread's figures.
    plugin_host: ObjectId,
    /// The `seat` object, which `publish_seat` writes from the snapshot's seat.
    seat: ObjectId,
    /// How many bells the last snapshot counted, so `apply` raises the signal once per
    /// ring rather than once per snapshot.
    bells: u64,
    /// The lock state last published, so a snapshot that repeats it raises nothing. None
    /// until the first snapshot.
    lock_published: Option<LockState>,
    /// How many lock state changes have been published: the `session` object's lock_revision.
    lock_revision: u64,
    /// The sequence of the last menu request emitted, so each request is raised once.
    menu_seq: u64,
    /// Last published state per window, kept so each new snapshot is diffed against it and
    /// unchanged properties are not rewritten.
    windows: BTreeMap<WindowId, PublishedWindow>,
    /// Last published state per workspace, diffed the same way as `windows`.
    workspaces: BTreeMap<WorkspaceId, PublishedWorkspace>,
    /// Last published state per output, keyed by the engine's output id.
    outputs: BTreeMap<OutputId, PublishedOutput>,
}

impl SessionSync {
    /// Builds the graph and its `session` object.
    ///
    /// # Errors
    ///
    /// [`ModelError`] when the schema does not declare the `session` object or the
    /// version property, which would mean the embedded catalog and this module
    /// disagree.
    pub fn new(catalog: Catalog, version: Version) -> Result<SessionSync, ModelError> {
        let mut graph = Graph::new(catalog);
        // The schema declares one property per slot, so the object cannot be created without
        // them: the plan's default providers are what a session publishes before anyone claims
        // anything, which is also what makes "nobody provides this slot yet" readable.
        // The lock properties start at "no state published yet": unavailable, at revision zero.
        // The schema needs a value for `lock_state`, so it starts at the state a lock starts in.
        let mut properties = Fields::from([
            (member::VERSION.to_owned(), Value::Text(version.to_string())),
            // The backend is built after the graph, so the property holds nothing until `set_backend` names it,
            // which `Compositor::run` does before the session is ready.
            (member::BACKEND.to_owned(), Value::Text(String::new())),
            // The configuration file is named the same way, by `set_config_file`.
            (member::CONFIG_FILE.to_owned(), Value::Text(String::new())),
            (
                member::LOCK_STATE.to_owned(),
                Value::Text(lock_state_name(LockState::Unlocked).to_owned()),
            ),
            (member::LOCK_AVAILABLE.to_owned(), Value::Bool(false)),
            (member::LOCK_REVISION.to_owned(), Value::Uint(0)),
            // No X server until the dispatcher publishes the X11 state, and the keyring is on until a document says otherwise.
            (member::X11_DISPLAY.to_owned(), Value::Text(String::new())),
            (member::X11_PENDING.to_owned(), Value::Bool(false)),
            (member::KEYRING_ENABLED.to_owned(), Value::Bool(true)),
            (member::WINDOW_COUNT.to_owned(), Value::Uint(0)),
            (member::CLIENT_COUNT.to_owned(), Value::Uint(0)),
            (member::LAYER_SURFACE_COUNT.to_owned(), Value::Uint(0)),
            (member::POPUP_COUNT.to_owned(), Value::Uint(0)),
        ]);
        properties.extend(gnoblin_model::Slots::new().fields());
        let session = graph.create(TypeKey::gnoblin("session"), properties)?;
        let idle_properties = Fields::from([
            (member::IDLE_MS.to_owned(), Value::Uint(0)),
            (member::INHIBITORS.to_owned(), Value::Uint(0)),
        ]);
        let idle = graph.create(TypeKey::gnoblin("idle"), idle_properties)?;
        let settings = graph.create(TypeKey::gnoblin("settings"), super::settings::defaults())?;
        let input_devices = graph.create(
            TypeKey::gnoblin("input_devices"),
            Fields::from([(member::DEVICES.to_owned(), Value::List(Vec::new()))]),
        )?;
        // Nothing has run and nothing is under the pointer until the first figures arrive.
        let plugin_host = graph.create(
            TypeKey::gnoblin("plugin_host"),
            Fields::from([
                (member::TURN_MAX_MS.to_owned(), Value::Double(0.0)),
                (member::TURN_MAX_PLUGIN.to_owned(), Value::Text(String::new())),
                (member::STRIKES.to_owned(), Value::List(Vec::new())),
            ]),
        )?;
        let seat = graph.create(
            TypeKey::gnoblin("seat"),
            seat_fields(&ObservedSeat::default(), String::new()),
        )?;
        Ok(SessionSync {
            graph,
            session,
            idle,
            settings,
            input_devices,
            plugin_host,
            seat,
            bells: 0,
            lock_published: None,
            lock_revision: 0,
            menu_seq: 0,
            windows: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            outputs: BTreeMap::new(),
        })
    }

    /// How many bells this sync has raised.
    #[must_use]
    pub fn bells(&self) -> u64 {
        self.bells
    }

    /// Raises `session.reload_requested` for the runtime to act on.
    ///
    /// The runtime owns the document, so this only says that a reload was asked for. A
    /// failed raise is logged rather than returned: the request then waits for an answer
    /// that never comes, and the caller sees that through its own deadline.
    pub fn request_reload(&mut self, generation: u64) {
        let mut fields = Fields::new();
        fields.insert(member::GENERATION.to_owned(), Value::Uint(generation));
        if let Err(error) = self.graph.signal(self.session, member::RELOAD_REQUESTED, fields) {
            log::error!(area = "ipc", %error, "the session object declares no reload_requested signal");
        }
    }

    /// Publishes the backend the session runs on, as [`crate::Backend::name`] spells it. Called once at start,
    /// before [`SessionSync::ready`]: the backend is chosen before the session exists and never changes.
    pub fn set_backend(&mut self, name: &str) {
        self.set_if_changed(self.session, member::BACKEND, Value::Text(name.to_owned()));
    }

    /// Publishes the configuration file the session reads and watches (`gnoblin --config FILE`, else `config.kdl`). Called
    /// once at start, before [`SessionSync::ready`]; an empty path is a session with no configuration path.
    pub fn set_config_file(&mut self, path: &str) {
        self.set_if_changed(self.session, member::CONFIG_FILE, Value::Text(path.to_owned()));
    }

    /// Publishes the X11 state: the X server's `display` once it is ready, and whether a display is still `pending` (a server
    /// is starting). A program that needs `DISPLAY` waits while it is pending.
    pub fn set_x11(&mut self, display: Option<&str>, pending: bool) {
        self.set_if_changed(
            self.session,
            member::X11_DISPLAY,
            Value::Text(display.unwrap_or_default().to_owned()),
        );
        self.set_if_changed(self.session, member::X11_PENDING, Value::Bool(pending));
    }

    /// Publishes whether Gnoblin's keyring serves the session (the accepted document's `keyring.enabled`).
    pub fn set_keyring_enabled(&mut self, enabled: bool) {
        self.set_if_changed(self.session, member::KEYRING_ENABLED, Value::Bool(enabled));
    }

    /// Raises `session.ready`, once, when the IPC server is about to accept.
    ///
    /// A subscriber that connects afterwards starts from the snapshot instead, which
    /// is why this is a signal and not a property: "the session can accept requests"
    /// is an event, and the state it leaves behind is the version.
    pub fn ready(&mut self) {
        if let Err(error) = self.graph.signal(self.session, member::READY, Fields::new()) {
            log::error!(area = "ipc", %error, "the session object declares no ready signal");
        }
    }

    /// Raises the `session` signal of what logind said. A failed raise is logged: the plugins then do not hear it, and the
    /// services role's own bound on the sleep still holds.
    pub fn relay(&mut self, relayed: Relayed) {
        if let Err(error) = self.graph.signal(self.session, relayed.signal(), Fields::new()) {
            log::error!(area = "ipc", %error, signal = relayed.signal(), "the session object declares no such signal");
        }
    }

    /// The lock state last published, or [`None`] before the first snapshot.
    #[must_use]
    pub fn lock_state(&self) -> Option<LockState> {
        self.lock_published
    }

    /// Writes the `settings` object from the configuration's `appearance` and `cursor`
    /// tables. A property the configuration does not name takes its stock value, so a
    /// setting removed from the configuration reverts rather than sticking.
    pub fn publish_settings(&mut self, config: &gnoblin_config::Config) {
        let mut fields = super::settings::defaults();
        fields.extend(super::settings::from_config(config));
        for (property, value) in fields {
            self.set_if_changed(self.settings, &property, value);
        }
    }

    /// Writes the session properties `fields` names.
    ///
    /// The `session` object is the one object this process creates, so its properties are
    /// written here rather than by a snapshot: the slot registry changes when a
    /// connection claims a slot, which no snapshot knows about. A property the schema
    /// does not declare is refused by the graph, so a publication cannot invent one.
    ///
    /// # Errors
    ///
    /// [`ModelError`] when the schema does not declare a property or the value's type
    /// is wrong, which means a publication and the schema disagree.
    pub fn publish_session(&mut self, fields: &Fields) -> Result<(), ModelError> {
        for (property, value) in fields {
            self.graph.set(self.session, property, value.clone())?;
        }
        Ok(())
    }

    /// Raises `window.menu_requested` once for every menu request the snapshot carries
    /// that this session has not yet emitted, in the order the loop made them.
    ///
    /// The cursor is the request's sequence number, so a request is emitted once even
    /// though every snapshot carries the recent ones again. A request whose window is no
    /// longer published is skipped rather than guessed at: its menu has nowhere to appear.
    fn raise_menu_requests(&mut self, snapshot: &SessionSnapshot) {
        for request in snapshot.menu_requests() {
            if request.seq() <= self.menu_seq {
                continue;
            }
            self.menu_seq = request.seq();
            let Some(published) = self.windows.get(&request.window()) else {
                continue;
            };
            let anchor = request.anchor();
            let mut fields = Fields::new();
            fields.insert(member::X.to_owned(), Value::Int(i64::from(anchor.x())));
            fields.insert(member::Y.to_owned(), Value::Int(i64::from(anchor.y())));
            fields.insert(member::WIDTH.to_owned(), Value::Uint(u64::from(anchor.width())));
            fields.insert(member::HEIGHT.to_owned(), Value::Uint(u64::from(anchor.height())));
            fields.insert(
                member::SOURCE.to_owned(),
                Value::Text(request.source().as_str().to_owned()),
            );
            fields.insert(member::SEAT.to_owned(), Value::Text(request.seat().to_owned()));
            if let Err(error) = self.graph.signal(published.object, member::MENU_REQUESTED, fields) {
                log::error!(area = "ipc", %error, "the window object declares no menu_requested signal");
            }
        }
    }

    /// Raises `session.bell` once for every ring the snapshot counted since the last one.
    ///
    /// The snapshot carries a count rather than a queue: a reader that missed one still
    /// learns that it happened, and a compositor that served ten bells between two
    /// snapshots raises the signal for each of them, so a subscriber's count always
    /// reaches the snapshot's.
    fn raise_bell(&mut self, bells: u64) {
        while self.bells < bells {
            self.bells = self.bells.saturating_add(1);
            let mut fields = Fields::new();
            fields.insert(member::COUNT.to_owned(), Value::Uint(self.bells));
            if let Err(error) = self.graph.signal(self.session, member::BELL, fields) {
                log::error!(area = "ipc", %error, "the session object declares no bell signal");
                return;
            }
        }
    }

    /// Applies a snapshot: creates, changes and closes objects to match it.
    ///
    /// # Errors
    ///
    /// [`ModelError`] when the schema refuses a write this module makes. Nothing is
    /// half-applied: the graph validates before it publishes, so a refused property
    /// Applies a snapshot: creates, changes and closes objects to match it.
    ///
    /// Every object is published independently. A refused write is recorded against
    /// the object's kind and id and the rest of the snapshot still publishes, so one
    /// bad object cannot hide the others. The error lists every failure.
    ///
    /// # Errors
    ///
    /// [`PublishError`] when the schema refuses a write this module makes, naming each
    /// object that could not be published.
    pub fn apply(&mut self, snapshot: &SessionSnapshot) -> Result<(), PublishError> {
        self.raise_menu_requests(snapshot);
        self.raise_bell(snapshot.bells());
        let mut failures = Vec::new();
        self.apply_windows(snapshot, &mut failures);
        self.apply_outputs(snapshot, &mut failures);
        self.apply_workspaces(snapshot, &mut failures);
        self.publish_lock_state(snapshot.lock_state());
        self.publish_idle(snapshot.idle_ms(), snapshot.inhibitors());
        self.publish_counts(snapshot);
        if failures.is_empty() {
            Ok(())
        } else {
            Err(PublishError { failures })
        }
    }

    /// Publishes the lock state the snapshot carries on the `session` object, and raises
    /// `lock_state_changed` once per change with the revision it published.
    ///
    /// A state already published raises nothing, so a repeat snapshot is quiet. The revision
    /// is the count of changes, which lets a reader that missed a signal see the gap.
    fn publish_lock_state(&mut self, state: LockState) {
        if self.lock_published == Some(state) {
            return;
        }
        self.lock_published = Some(state);
        self.lock_revision = self.lock_revision.saturating_add(1);
        let name = lock_state_name(state);
        self.set_if_changed(self.session, member::LOCK_AVAILABLE, Value::Bool(true));
        self.set_if_changed(self.session, member::LOCK_STATE, Value::Text(name.to_owned()));
        self.set_if_changed(self.session, member::LOCK_REVISION, Value::Uint(self.lock_revision));
        let fields = Fields::from([
            (member::STATE.to_owned(), Value::Text(name.to_owned())),
            (member::REVISION.to_owned(), Value::Uint(self.lock_revision)),
        ]);
        if let Err(error) = self.graph.signal(self.session, member::LOCK_STATE_CHANGED, fields) {
            log::error!(area = "ipc", %error, "the session object declares no lock_state_changed signal");
        }
    }

    /// Writes one property only when its value differs, so a repeat snapshot publishes nothing.
    fn set_if_changed(&mut self, object: ObjectId, property: &str, value: Value) {
        if self.graph.object(object).and_then(|live| live.property(property)) == Some(&value) {
            return;
        }
        if let Err(error) = self.graph.set(object, property, value) {
            log::error!(area = "ipc", %error, property, "an object declares no such property");
        }
    }

    /// Writes the `input_devices` object's devices property: the device each per-device entry in force names, in the order the
    /// entries are laid.
    pub fn publish_device_entries(&mut self, devices: Vec<String>) {
        let devices = Value::List(devices.into_iter().map(Value::Text).collect());
        self.set_if_changed(self.input_devices, member::DEVICES, devices);
    }

    /// Writes the `plugin_host` object from what the plugin thread did in the last second.
    pub fn publish_plugin_host(&mut self, figures: &crate::inproc_plugin::PluginFigures) {
        let strikes = figures
            .strikes
            .iter()
            .map(|(name, count)| Value::Text(format!("{name}:{count}")))
            .collect();
        let fields = Fields::from([
            (member::TURN_MAX_MS.to_owned(), Value::Double(figures.turn_max_ms)),
            (
                member::TURN_MAX_PLUGIN.to_owned(),
                Value::Text(figures.turn_max_plugin.clone()),
            ),
            (member::STRIKES.to_owned(), Value::List(strikes)),
        ]);
        for (property, value) in fields {
            self.set_if_changed(self.plugin_host, &property, value);
        }
    }

    /// Writes the `seat` object from the snapshot's seat. `plugin` is the name of the plugin that drew the node under the
    /// pointer, when a plugin did.
    pub fn publish_seat(&mut self, seat: &ObservedSeat, plugin: String) {
        for (property, value) in seat_fields(seat, plugin) {
            self.set_if_changed(self.seat, &property, value);
        }
    }

    /// Writes the `session` object's counts: the windows and layer surfaces the snapshot lists, and the clients and popups it counted.
    fn publish_counts(&mut self, snapshot: &SessionSnapshot) {
        let count = |value: usize| Value::Uint(u64::try_from(value).unwrap_or(u64::MAX));
        let counted = snapshot.counts();
        for (property, value) in [
            (member::WINDOW_COUNT, count(snapshot.len())),
            (member::CLIENT_COUNT, count(counted.clients)),
            (member::LAYER_SURFACE_COUNT, count(snapshot.layers().len())),
            (member::POPUP_COUNT, count(counted.popups)),
        ] {
            self.set_if_changed(self.session, property, value);
        }
    }

    /// Writes the `idle` object's idle_ms and inhibitors properties from the snapshot.
    ///
    /// These are what `IdleMonitor.GetIdletime` and the ScreenSaver inhibit count read, so a
    /// reader that finds no `idle` object fails closed rather than reporting zero idle time.
    fn publish_idle(&mut self, idle_ms: u64, inhibitors: usize) {
        let inhibitors = u64::try_from(inhibitors).unwrap_or(u64::MAX);
        let fields = Fields::from([
            (member::IDLE_MS.to_owned(), Value::Uint(idle_ms)),
            (member::INHIBITORS.to_owned(), Value::Uint(inhibitors)),
        ]);
        for (property, value) in fields {
            self.set_if_changed(self.idle, &property, value);
        }
    }

    /// Creates, changes and closes window objects to match the snapshot.
    fn apply_windows(&mut self, snapshot: &SessionSnapshot, failures: &mut Vec<PublishFailure>) {
        let focus = snapshot.focus();
        let mut seen = BTreeSet::new();
        for window in snapshot.windows() {
            seen.insert(window.id);
            if let Err(error) = self.publish_window(window, focus) {
                failures.push(PublishFailure::new("window", window.id.get(), error));
            }
        }
        let lost: Vec<WindowId> = self
            .windows
            .keys()
            .filter(|window| !seen.contains(window))
            .copied()
            .collect();
        for window in lost {
            if let Some(published) = self.windows.remove(&window) {
                // The object's own end is the one event. The schema also declares a
                // `closed` signal, and it is deliberately not raised as well: a
                // subscriber would learn the same thing twice.
                if let Err(error) = self.graph.close(published.object) {
                    failures.push(PublishFailure::new("window", window.get(), error));
                }
            }
        }
    }

    /// Creates or updates one window object.
    fn publish_window(&mut self, window: &ObservedWindow, focus: Option<WindowId>) -> Result<(), ModelError> {
        let focused = focus == Some(window.id);
        let icon = window.icon_name.clone().unwrap_or_default();
        let tag = window.tag.clone().unwrap_or_default();
        let Some(previous) = self.windows.get(&window.id).cloned() else {
            let properties = window_properties(window.id, window);
            let object = self.graph.create(TypeKey::gnoblin("window"), properties)?;
            self.windows.insert(
                window.id,
                PublishedWindow {
                    figures: WindowFigures::of(window),
                    object,
                    title: window.title.clone(),
                    app_id: window.app_id.clone(),
                    pid: window.pid,
                    focused,
                    icon,
                    tag,
                    modal: window.modal,
                    unresponsive: window.unresponsive,
                    geometry: window.geometry,
                },
            );
            return Ok(());
        };
        let object = previous.object;
        if previous.title != window.title {
            self.graph
                .set(object, member::TITLE, Value::Text(window.title.clone()))?;
        }
        if previous.app_id != window.app_id {
            self.graph
                .set(object, member::APP_ID, Value::Text(window.app_id.clone()))?;
        }
        if previous.pid != window.pid {
            self.graph
                .set(object, member::PID, Value::Uint(pid_value(window.pid)))?;
        }
        if previous.focused != focused {
            self.graph.set(object, member::FOCUSED, Value::Bool(focused))?;
        }
        if previous.icon != icon {
            self.graph.set(object, member::ICON, Value::Text(icon.clone()))?;
        }
        if previous.tag != tag {
            self.graph.set(object, member::TAG, Value::Text(tag.clone()))?;
        }
        if previous.modal != window.modal {
            self.graph.set(object, member::MODAL, Value::Bool(window.modal))?;
        }
        if previous.unresponsive != window.unresponsive {
            self.graph
                .set(object, member::UNRESPONSIVE, Value::Bool(window.unresponsive))?;
        }
        if previous.geometry != window.geometry {
            self.set_geometry(object, window.geometry)?;
        }
        let figures = WindowFigures::of(window);
        if previous.figures != figures {
            for (name, value) in figures.fields() {
                self.set_if_changed(object, name, value);
            }
        }
        self.windows.insert(
            window.id,
            PublishedWindow {
                figures,
                object,
                title: window.title.clone(),
                app_id: window.app_id.clone(),
                pid: window.pid,
                focused,
                icon,
                tag,
                modal: window.modal,
                unresponsive: window.unresponsive,
                geometry: window.geometry,
            },
        );
        Ok(())
    }

    /// Creates, changes and closes `output` objects to match the snapshot.
    fn apply_outputs(&mut self, snapshot: &SessionSnapshot, failures: &mut Vec<PublishFailure>) {
        let mut seen = BTreeSet::new();
        for output in snapshot.output_details() {
            seen.insert(output.id);
            if let Err(error) = self.publish_output(output) {
                failures.push(PublishFailure::new("output", output.id.get(), error));
            }
        }
        let lost: Vec<OutputId> = self.outputs.keys().filter(|id| !seen.contains(id)).copied().collect();
        for id in lost {
            let Some(published) = self.outputs.remove(&id) else {
                continue;
            };
            if let Err(error) = self.graph.close(published.object) {
                failures.push(PublishFailure::new("output", id.get(), error));
            }
        }
    }

    /// Creates or updates one output object.
    ///
    /// A create publishes every property the schema declares, so the graph accepts the
    /// object; an update publishes only the properties whose values moved.
    fn publish_output(&mut self, output: &ObservedOutput) -> Result<(), ModelError> {
        let fields = Self::output_fields(output);
        let Some(previous) = self.outputs.get(&output.id).cloned() else {
            let object = self.graph.create(TypeKey::gnoblin("output"), fields.clone())?;
            self.outputs.insert(
                output.id,
                PublishedOutput {
                    object,
                    name: output.name.clone(),
                    fields,
                },
            );
            return Ok(());
        };
        for (name, value) in &fields {
            if previous.fields.get(name) != Some(value) {
                self.graph.set(previous.object, name, value.clone())?;
            }
        }
        self.outputs.insert(
            output.id,
            PublishedOutput {
                name: output.name.clone(),
                fields,
                ..previous
            },
        );
        Ok(())
    }

    /// The properties the `output` schema declares, from what the backend reports.
    ///
    /// A value the backend does not report arrives as the schema's empty default, so
    /// nothing here is invented hardware data.
    fn output_fields(output: &ObservedOutput) -> Fields {
        // An output that has presented no frames yet publishes zeros, the schema's default.
        let frames = output.frames.unwrap_or_default();
        let renderer = &output.renderer;
        let memory = output.memory;
        // Bytes and counts are doubles like the screen node's; one below 2^53 is exact.
        let bytes = |name: &str, value: u64| (name.to_owned(), Value::Double(value as f64));
        let mut fields = Fields::from([
            (member::NAME.to_owned(), Value::Text(output.name.clone())),
            ("make".to_owned(), Value::Text(output.make.clone())),
            ("model".to_owned(), Value::Text(output.model.clone())),
            (
                "modes".to_owned(),
                Value::List(output.modes.iter().cloned().map(Value::Text).collect()),
            ),
            ("mode".to_owned(), Value::Text(output.mode.clone())),
            ("scale".to_owned(), Value::Double(output.scale.as_f64())),
            ("supersample".to_owned(), Value::Double(output.supersample.as_f64())),
            ("transform".to_owned(), Value::Uint(u64::from(output.transform))),
            ("primary".to_owned(), Value::Bool(output.primary)),
            ("enabled".to_owned(), Value::Bool(output.enabled)),
            ("x".to_owned(), Value::Int(i64::from(output.rect.x))),
            ("y".to_owned(), Value::Int(i64::from(output.rect.y))),
            ("width".to_owned(), Value::Uint(u64::from(output.rect.width))),
            ("height".to_owned(), Value::Uint(u64::from(output.rect.height))),
            ("hdr".to_owned(), Value::Bool(output.hdr)),
            (
                "hdr_refused".to_owned(),
                Value::Text(output.hdr_refused.clone().unwrap_or_default()),
            ),
            ("frame_draw_ms".to_owned(), Value::Double(frames.draw_ms)),
            ("frame_draw_max_ms".to_owned(), Value::Double(frames.draw_max_ms)),
            ("frame_interval_ms".to_owned(), Value::Double(frames.interval_ms)),
            (
                "frame_interval_max_ms".to_owned(),
                Value::Double(frames.interval_max_ms),
            ),
            // Counts are doubles like the screen node's; one below 2^53 is exact.
            (
                "frame_missed_total".to_owned(),
                Value::Double(frames.missed_total as f64),
            ),
            (
                "frame_presented_total".to_owned(),
                Value::Double(frames.presented_total as f64),
            ),
            ("renderer_kind".to_owned(), Value::Text(renderer.kind.to_owned())),
            (
                "renderer_api_version".to_owned(),
                Value::Text(renderer.api_version.clone()),
            ),
            ("renderer_device".to_owned(), Value::Text(renderer.device.clone())),
            ("renderer_driver".to_owned(), Value::Text(renderer.driver.clone())),
            (
                "renderer_driver_info".to_owned(),
                Value::Text(renderer.driver_info.clone()),
            ),
        ]);
        fields.extend([
            bytes("gpu_memory_target_bytes", memory.target),
            bytes("gpu_memory_scratch_bytes", memory.scratch),
            bytes("gpu_memory_staging_bytes", memory.staging),
            bytes("gpu_memory_views_bytes", memory.views),
            bytes("gpu_memory_capture_bytes", memory.capture),
            bytes("gpu_memory_bytes", memory.total),
            bytes("gpu_memory_clients_bytes", memory.clients),
            bytes("gpu_memory_budget_bytes", memory.budget),
            bytes("gpu_memory_refused_total", memory.refused),
            bytes("gpu_memory_evicted_total", memory.evicted),
        ]);
        fields
    }

    /// Creates, changes and closes `workspace` objects to match the snapshot.
    fn apply_workspaces(&mut self, snapshot: &SessionSnapshot, failures: &mut Vec<PublishFailure>) {
        let mut seen = BTreeSet::new();
        for workspace in snapshot.workspaces() {
            seen.insert(workspace.id);
            if let Err(error) = self.publish_workspace(workspace) {
                failures.push(PublishFailure::new("workspace", workspace.id.get(), error));
            }
        }
        let lost: Vec<WorkspaceId> = self
            .workspaces
            .keys()
            .filter(|id| !seen.contains(id))
            .copied()
            .collect();
        for id in lost {
            let Some(published) = self.workspaces.remove(&id) else {
                continue;
            };
            if let Err(error) = self.graph.close(published.object) {
                failures.push(PublishFailure::new("workspace", id.get(), error));
            }
        }
    }

    /// Creates the `workspace` object the first time the snapshot names its workspace, with every property the schema declares,
    /// and afterwards publishes only the properties whose values moved.
    fn publish_workspace(&mut self, workspace: &ObservedWorkspace) -> Result<(), ModelError> {
        let fields = Fields::from([
            (member::ID.to_owned(), Value::Uint(workspace.id.get())),
            (member::DESKTOP_ID.to_owned(), Value::Text(workspace.desktop_id.clone())),
            (member::NAME.to_owned(), Value::Text(workspace.name.clone())),
            (member::OUTPUT.to_owned(), Value::Text(workspace.output.clone())),
            (member::ACTIVE.to_owned(), Value::Bool(workspace.active)),
        ]);
        let Some(previous) = self.workspaces.get_mut(&workspace.id) else {
            let object = self.graph.create(TypeKey::gnoblin("workspace"), fields.clone())?;
            self.workspaces
                .insert(workspace.id, PublishedWorkspace { object, fields });
            return Ok(());
        };
        for (name, value) in &fields {
            if previous.fields.get(name) != Some(value) {
                self.graph.set(previous.object, name, value.clone())?;
            }
        }
        previous.fields = fields;
        Ok(())
    }

    /// The graph, for a caller that reads state.
    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The graph, for a caller that subscribes, calls or completes.
    pub fn graph_mut(&mut self) -> &mut Graph {
        &mut self.graph
    }

    /// The `session` object's identity.
    #[must_use]
    pub fn session(&self) -> ObjectId {
        self.session
    }

    /// The workspace an object stands for, if it is one this graph publishes.
    #[must_use]
    pub fn workspace_of(&self, object: ObjectId) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|(_, published)| published.object == object)
            .map(|(workspace, _)| *workspace)
    }

    /// The output an object stands for, if it is one this graph publishes.
    #[must_use]
    pub fn output_of(&self, object: ObjectId) -> Option<(OutputId, String)> {
        self.outputs
            .iter()
            .find(|(_, published)| published.object == object)
            .map(|(output, published)| (*output, published.name.clone()))
    }

    /// Every output this graph publishes, in output-number order: its number, connector and the identity of its object.
    pub fn published_outputs(&self) -> impl Iterator<Item = (OutputId, &str, ObjectId)> {
        self.outputs
            .iter()
            .map(|(output, published)| (*output, published.name.as_str(), published.object))
    }

    /// The window an object stands for, if it is one this graph publishes.
    ///
    /// It is how a method call finds the window it is about: the wire carries an
    /// object identity, and the window manager speaks window identities.
    #[must_use]
    pub fn window_of(&self, object: ObjectId) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, published)| published.object == object)
            .map(|(window, _)| *window)
    }

    /// Every window this graph publishes, in window identity order.
    pub fn windows(&self) -> impl Iterator<Item = (WindowId, ObjectId)> + '_ {
        self.windows
            .iter()
            .map(|(window, published)| (*window, published.object))
    }

    /// Subscribes at the graph's current revision.
    pub fn subscribe(&mut self, filter: Filter) -> Subscription {
        self.graph.subscribe(filter)
    }

    /// The next observation for a subscription, in revision order.
    pub fn next(&mut self, subscription: &Subscription) -> Option<Observation> {
        self.graph.next(subscription)
    }

    /// Drops a subscription's queue.
    pub fn unsubscribe(&mut self, subscription: gnoblin_types::SubscriptionId) {
        let _ = self.graph.unsubscribe(subscription);
    }

    /// Publishes one frame rectangle as four property diffs.
    fn set_geometry(&mut self, object: ObjectId, geometry: Rect) -> Result<(), ModelError> {
        // The snapshot can carry a negative extent only for an empty rectangle; the
        // schema's extents are unsigned, so an empty one is published as zero.
        let width = u64::from(geometry.width);
        let height = u64::from(geometry.height);
        self.graph.set(object, member::X, Value::Int(i64::from(geometry.x)))?;
        self.graph.set(object, member::Y, Value::Int(i64::from(geometry.y)))?;
        self.graph.set(object, member::WIDTH, Value::Uint(width))?;
        self.graph.set(object, member::HEIGHT, Value::Uint(height))?;
        Ok(())
    }
}

/// The pid as the schema publishes it: 0 when the compositor cannot name the process.
///
/// The model has no null, and a pid of 0 is never a real client, so a script runtime
/// reads 0 as null.
fn pid_value(pid: Option<u32>) -> u64 {
    pid.map_or(0, u64::from)
}

/// Every property a new `window` object is created with.
fn window_properties(window: WindowId, observed: &gnoblin_wayland::ObservedWindow) -> Fields {
    // `mapped` and `visible` are the session's own vocabulary and the schema declares
    // neither: a plugin decides what to show from focus and geometry, and the plan's
    // window slice grows a property only when a plugin needs it. `visible` is also
    // workspace policy rather than a property of the window.
    Fields::from([
        (member::ID.to_owned(), Value::Uint(window.get())),
        (member::TITLE.to_owned(), Value::Text(observed.title.clone())),
        (member::APP_ID.to_owned(), Value::Text(observed.app_id.clone())),
        (member::PID.to_owned(), Value::Uint(pid_value(observed.pid))),
        (member::FOCUSED.to_owned(), Value::Bool(observed.focused)),
        (member::X.to_owned(), Value::Int(i64::from(observed.geometry.x))),
        (member::Y.to_owned(), Value::Int(i64::from(observed.geometry.y))),
        (
            member::WIDTH.to_owned(),
            Value::Uint(u64::from(observed.geometry.width)),
        ),
        (
            member::HEIGHT.to_owned(),
            Value::Uint(u64::from(observed.geometry.height)),
        ),
        (
            member::ICON.to_owned(),
            Value::Text(observed.icon_name.clone().unwrap_or_default()),
        ),
        (
            member::TAG.to_owned(),
            Value::Text(observed.tag.clone().unwrap_or_default()),
        ),
        (member::MODAL.to_owned(), Value::Bool(observed.modal)),
        (member::UNRESPONSIVE.to_owned(), Value::Bool(observed.unresponsive)),
    ])
    .into_iter()
    .chain(
        WindowFigures::of(observed)
            .fields()
            .map(|(name, value)| (name.to_owned(), value)),
    )
    .collect()
}

#[cfg(test)]
mod tests {
    use gnoblin_model::{Filter, Observation, Subscription, Value};
    use gnoblin_types::{OutputId, Rect, Scale, Version, WindowId};
    use gnoblin_wayland::{ObservedOutput, ObservedWindow, SessionSnapshot};

    use super::SessionSync;

    fn version() -> Version {
        Version::new(0, 2, 0)
    }

    fn store() -> SessionSync {
        SessionSync::new(crate::schema::catalog().expect("the schema"), version()).expect("the session object")
    }

    fn window(id: u64, title: &str, focused: bool, geometry: Rect) -> ObservedWindow {
        ObservedWindow {
            id: WindowId::new(id),
            title: title.to_owned(),
            app_id: "org.gnoblin.Test".to_owned(),
            pid: None,
            mapped: true,
            visible: true,
            focused,
            geometry,
            icon_name: None,
            icon_buffer_count: 0,
            tag: None,
            modal: false,
            unresponsive: false,
            transient_for: None,
            buffer_scale: 1.0,
            xwayland: false,
            commit_rate: 0.0,
        }
    }

    fn snapshot(windows: Vec<ObservedWindow>, focus: Option<WindowId>) -> SessionSnapshot {
        SessionSnapshot::from_parts(Vec::new(), focus, windows)
    }

    /// Every observation a subscription has queued, drained.
    fn drained(store: &mut SessionSync, subscription: &Subscription) -> Vec<Observation> {
        let mut observations = Vec::new();
        while let Some(observation) = store.next(subscription) {
            observations.push(observation);
        }
        observations
    }

    fn opened<'a>(observations: &'a [Observation], ty: &str) -> &'a gnoblin_model::ObjectView {
        observations
            .iter()
            .find_map(|observation| match observation {
                Observation::Opened { view, .. } if view.ty().to_string() == ty => Some(view),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no `{ty}` opened in {observations:#?}"))
    }

    fn output(id: u64, name: &str, rect: Rect) -> ObservedOutput {
        ObservedOutput {
            id: OutputId::new(id),
            name: name.to_owned(),
            make: String::new(),
            model: String::new(),
            modes: vec!["1920x1080@60.000".to_owned()],
            mode: "1920x1080@60.000".to_owned(),
            scale: Scale::integral(1),
            supersample: Scale::integral(1),
            transform: 0,
            primary: true,
            enabled: true,
            rect,
            hdr: false,
            hdr_refused: None,
            frames: None,
            renderer: Default::default(),
            memory: Default::default(),
        }
    }

    #[test]
    fn an_output_carries_every_declared_property() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        let snapshot =
            snapshot(Vec::new(), None).with_output_details(vec![output(1, "DP-1", Rect::new(0, 0, 1920, 1080))]);
        store.apply(&snapshot).expect("the graph accepts the output");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.output");
        assert_eq!(view.property("name"), Some(&Value::Text("DP-1".to_owned())));
        assert_eq!(view.property("make"), Some(&Value::Text(String::new())));
        assert_eq!(view.property("model"), Some(&Value::Text(String::new())));
        assert_eq!(
            view.property("modes"),
            Some(&Value::List(vec![Value::Text("1920x1080@60.000".to_owned())]))
        );
        assert_eq!(view.property("mode"), Some(&Value::Text("1920x1080@60.000".to_owned())));
        assert_eq!(view.property("scale"), Some(&Value::Double(1.0)));
        assert_eq!(view.property("transform"), Some(&Value::Uint(0)));
        assert_eq!(view.property("primary"), Some(&Value::Bool(true)));
        assert_eq!(view.property("enabled"), Some(&Value::Bool(true)));
        assert_eq!(view.property("x"), Some(&Value::Int(0)));
        assert_eq!(view.property("y"), Some(&Value::Int(0)));
        assert_eq!(view.property("width"), Some(&Value::Uint(1920)));
        assert_eq!(view.property("height"), Some(&Value::Uint(1080)));
        assert_eq!(view.property("hdr"), Some(&Value::Bool(false)));
        assert_eq!(view.property("hdr_refused"), Some(&Value::Text(String::new())));
        assert_eq!(
            view.property("frame_presented_total"),
            Some(&Value::Double(0.0)),
            "no frame presented yet"
        );
        assert_eq!(
            view.property("renderer_kind"),
            Some(&Value::Text(String::new())),
            "no renderer made yet"
        );
    }

    /// An output's frame figures and what draws it are published, and a new period's figures change them.
    #[test]
    fn an_output_publishes_its_frame_timing_and_its_renderer() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        let mut drawn = output(1, "DP-1", Rect::new(0, 0, 1920, 1080));
        drawn.renderer.kind = "vulkan";
        drawn.renderer.api_version = "1.4.311".to_owned();
        drawn.renderer.device = "AMD Radeon RX 9060 XT (RADV GFX1200)".to_owned();
        drawn.renderer.driver = "radv".to_owned();
        drawn.renderer.driver_info = "Mesa 25.1.3".to_owned();
        let mut frames = drawn.frames.unwrap_or_default();
        frames.draw_ms = 1.25;
        frames.draw_max_ms = 3.5;
        frames.interval_ms = 16.7;
        frames.interval_max_ms = 33.4;
        frames.missed_total = 2;
        frames.presented_total = 240;
        drawn.frames = Some(frames);
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![drawn.clone()]))
            .expect("the graph accepts the output");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.output");
        for (name, value) in [
            ("frame_draw_ms", 1.25),
            ("frame_draw_max_ms", 3.5),
            ("frame_interval_ms", 16.7),
            ("frame_interval_max_ms", 33.4),
            ("frame_missed_total", 2.0),
            ("frame_presented_total", 240.0),
        ] {
            assert_eq!(view.property(name), Some(&Value::Double(value)), "{name}");
        }
        for (name, value) in [
            ("renderer_kind", "vulkan"),
            ("renderer_api_version", "1.4.311"),
            ("renderer_device", "AMD Radeon RX 9060 XT (RADV GFX1200)"),
            ("renderer_driver", "radv"),
            ("renderer_driver_info", "Mesa 25.1.3"),
        ] {
            assert_eq!(view.property(name), Some(&Value::Text(value.to_owned())), "{name}");
        }

        frames.presented_total = 270;
        drawn.frames = Some(frames);
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![drawn]))
            .expect("the graph accepts the change");
        let observations = drained(&mut store, &subscription);
        let changed: Vec<&str> = observations
            .iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, .. } => Some(property.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(changed, ["frame_presented_total"], "only the figure that moved is told");
    }

    /// What the graph holds for `property` of `object`.
    fn held(store: &SessionSync, object: gnoblin_model::ObjectId, property: &str) -> Value {
        store
            .graph
            .object(object)
            .and_then(|live| live.property(property).cloned())
            .unwrap_or_else(|| panic!("no `{property}` on the object"))
    }

    fn changed_properties(observations: &[Observation]) -> Vec<&str> {
        let mut changed: Vec<&str> = observations
            .iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, .. } => Some(property.as_str()),
                _ => None,
            })
            .collect();
        changed.sort_unstable();
        changed
    }

    /// The plugin thread's figures are published as the `plugin_host` object, and a figure that did not move is not told again.
    #[test]
    fn the_plugin_thread_figures_are_published_and_only_a_change_is_told() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        drained(&mut store, &subscription);
        let figures = crate::inproc_plugin::PluginFigures {
            turn_max_ms: 120.5,
            turn_max_plugin: "dock".to_owned(),
            strikes: vec![("dock".to_owned(), 1), ("bar".to_owned(), 0)],
            read_again: None,
        };
        store.publish_plugin_host(&figures);
        let observations = drained(&mut store, &subscription);
        assert_eq!(
            changed_properties(&observations),
            ["strikes", "turn_max_ms", "turn_max_plugin"]
        );
        let host = store.plugin_host;
        assert_eq!(held(&store, host, "turn_max_ms"), Value::Double(120.5));
        assert_eq!(held(&store, host, "turn_max_plugin"), Value::Text("dock".to_owned()));
        assert_eq!(
            held(&store, host, "strikes"),
            Value::List(vec![Value::Text("dock:1".to_owned()), Value::Text("bar:0".to_owned())])
        );

        store.publish_plugin_host(&figures);
        assert!(
            drained(&mut store, &subscription).is_empty(),
            "the same figures tell nothing"
        );
        store.publish_plugin_host(&crate::inproc_plugin::PluginFigures {
            turn_max_ms: 0.0,
            turn_max_plugin: String::new(),
            ..figures
        });
        assert_eq!(
            changed_properties(&drained(&mut store, &subscription)),
            ["turn_max_ms", "turn_max_plugin"],
            "an idle thread reads 0 and nobody, and its strikes stay what they were"
        );
    }

    /// The seat's pointer, what is under it, its owner and the keyboard are published as the `seat` object.
    #[test]
    fn the_seat_figures_are_published_with_the_plugin_that_owns_the_node_under_the_pointer() {
        use gnoblin_wayland::{ObservedSeat, PointerOwner, PointerSurface};

        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        drained(&mut store, &subscription);
        let seat = ObservedSeat {
            pointer_output: "DP-1".to_owned(),
            pointer_x: 100.5,
            pointer_y: 0.0,
            surface: PointerSurface::Plugin,
            owner: PointerOwner::Plugin(77),
            layout: "gb+dvorak".to_owned(),
            modifiers: vec!["shift", "caps-lock"],
        };
        store.publish_seat(&seat, "dock".to_owned());
        let observations = drained(&mut store, &subscription);
        assert_eq!(
            changed_properties(&observations),
            [
                "keyboard_layout",
                "modifiers",
                "pointer_output",
                "pointer_owner",
                "pointer_owner_kind",
                "pointer_surface",
                "pointer_x",
            ],
            "the pointer's y was already 0 and the rest moved"
        );
        let object = store.seat;
        assert_eq!(
            held(&store, object, "pointer_surface"),
            Value::Text("plugin".to_owned())
        );
        assert_eq!(
            held(&store, object, "pointer_owner_kind"),
            Value::Text("plugin".to_owned())
        );
        assert_eq!(held(&store, object, "pointer_owner"), Value::Text("dock".to_owned()));
        assert_eq!(
            held(&store, object, "modifiers"),
            Value::List(vec![
                Value::Text("shift".to_owned()),
                Value::Text("caps-lock".to_owned())
            ])
        );

        let over_a_client = ObservedSeat {
            surface: PointerSurface::Window,
            owner: PointerOwner::Client("org.gnoblin.Test".to_owned()),
            ..seat
        };
        store.publish_seat(&over_a_client, String::new());
        assert_eq!(
            held(&store, object, "pointer_owner_kind"),
            Value::Text("client".to_owned())
        );
        assert_eq!(
            held(&store, object, "pointer_owner"),
            Value::Text("org.gnoblin.Test".to_owned())
        );
    }

    /// The counts, and the figures a window carries beside what its client tells, are published from the snapshot.
    #[test]
    fn the_session_counts_and_a_windows_measured_figures_are_published() {
        use gnoblin_wayland::ObservedCounts;

        let mut store = store();
        let mut measured = window(1, "One", true, Rect::new(0, 0, 100, 100));
        measured.buffer_scale = 2.0;
        measured.xwayland = true;
        measured.commit_rate = 58.0;
        let snapshot = snapshot(vec![measured.clone()], None).with_counts(ObservedCounts { clients: 3, popups: 2 });
        store.apply(&snapshot).expect("applied");
        let session = store.session;
        assert_eq!(held(&store, session, "window_count"), Value::Uint(1));
        assert_eq!(held(&store, session, "client_count"), Value::Uint(3));
        assert_eq!(held(&store, session, "layer_surface_count"), Value::Uint(0));
        assert_eq!(held(&store, session, "popup_count"), Value::Uint(2));
        let object = store.windows.values().next().expect("the window").object;
        assert_eq!(held(&store, object, "buffer_scale"), Value::Double(2.0));
        assert_eq!(held(&store, object, "xwayland"), Value::Bool(true));
        assert_eq!(held(&store, object, "commit_rate"), Value::Double(58.0));

        measured.commit_rate = 0.0;
        store
            .apply(&SessionSnapshot::from_parts(Vec::new(), None, vec![measured]))
            .expect("applied");
        assert_eq!(
            held(&store, object, "commit_rate"),
            Value::Double(0.0),
            "a window that stopped committing reads 0"
        );
        assert_eq!(held(&store, session, "client_count"), Value::Uint(0));
    }

    /// An output's GPU memory is published beside its frame timing.
    #[test]
    fn an_output_publishes_what_it_holds_in_gpu_memory() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        let mut drawn = output(1, "DP-1", Rect::new(0, 0, 1920, 1080));
        drawn.memory.target = 8_294_400;
        drawn.memory.views = 1_000_000;
        drawn.memory.total = 9_294_400;
        drawn.memory.budget = 536_870_912;
        drawn.memory.refused = 2;
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![drawn]))
            .expect("the graph accepts the output");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.output");
        for (name, value) in [
            ("gpu_memory_target_bytes", 8_294_400.0),
            ("gpu_memory_views_bytes", 1_000_000.0),
            ("gpu_memory_bytes", 9_294_400.0),
            ("gpu_memory_budget_bytes", 536_870_912.0),
            ("gpu_memory_refused_total", 2.0),
            ("gpu_memory_scratch_bytes", 0.0),
        ] {
            assert_eq!(view.property(name), Some(&Value::Double(value)), "{name}");
        }
    }

    /// An output's signal and the reason its section's ask was refused are published, and change as other properties do.
    #[test]
    fn an_output_publishes_its_hdr_signal_and_why_it_was_refused() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        let refused = ObservedOutput {
            hdr_refused: Some("output 1 cannot be driven in HDR10: the monitor's EDID has no HDR static metadata block; it stays in SDR".to_owned()),
            ..output(1, "DP-1", Rect::new(0, 0, 1920, 1080))
        };
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![refused.clone()]))
            .expect("applied");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.output");
        assert_eq!(view.property("hdr"), Some(&Value::Bool(false)));
        assert_eq!(
            view.property("hdr_refused"),
            Some(&Value::Text(refused.hdr_refused.clone().unwrap_or_default()))
        );
        let driven = ObservedOutput {
            hdr: true,
            hdr_refused: None,
            ..refused
        };
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![driven]))
            .expect("applied");
        let mut changed: Vec<String> = drained(&mut store, &subscription)
            .into_iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, .. } => Some(property),
                _ => None,
            })
            .collect();
        changed.sort();
        assert_eq!(changed, vec!["hdr".to_owned(), "hdr_refused".to_owned()]);
    }

    #[test]
    fn a_changed_output_publishes_only_what_changed() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![output(
                1,
                "DP-1",
                Rect::new(0, 0, 1920, 1080),
            )]))
            .expect("applied");
        drained(&mut store, &subscription);
        let moved = ObservedOutput {
            rect: Rect::new(1920, 0, 1920, 1080),
            primary: false,
            ..output(1, "DP-1", Rect::new(0, 0, 1920, 1080))
        };
        store
            .apply(&snapshot(Vec::new(), None).with_output_details(vec![moved]))
            .expect("applied");
        let mut changed: Vec<String> = drained(&mut store, &subscription)
            .into_iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, .. } => Some(property),
                _ => None,
            })
            .collect();
        changed.sort();
        assert_eq!(changed, vec!["primary".to_owned(), "x".to_owned()]);
    }

    #[test]
    fn the_session_object_names_the_version_this_process_serves() {
        let mut store = store();
        // It exists before the first subscriber, so it arrives in the snapshot rather
        // than as an `opened`.
        let subscription = store.subscribe(Filter::Object(store.session()));
        let view = subscription
            .snapshot()
            .object(store.session())
            .expect("the session object is in the snapshot");
        assert_eq!(view.ty().to_string(), "gnoblin.session");
        assert_eq!(view.property("version"), Some(&Value::Text("0.2.0".to_owned())));
    }

    #[test]
    fn an_unchanged_snapshot_publishes_nothing() {
        let mut store = store();
        let state = snapshot(
            vec![window(1, "Editor", true, Rect::new(0, 0, 200, 150))],
            Some(WindowId::new(1)),
        );
        store.apply(&state).expect("applied");
        let subscription = store.subscribe(Filter::All);
        let revision = store.graph().revision();
        store.apply(&state).expect("applied again");
        assert_eq!(drained(&mut store, &subscription), Vec::new(), "a repeat is not a diff");
        assert_eq!(store.graph().revision(), revision, "and it does not bump the revision");
    }

    /// A bell is raised once per ring and never for a snapshot that did not ring: the
    /// count the snapshot carries is the only source, so a subscriber's own count
    /// reaches it and a repeated snapshot raises nothing.
    #[test]
    fn a_bell_is_raised_once_per_ring() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        let mut state = snapshot(Vec::new(), None);
        state = state.with_bells(1);
        store.apply(&state).expect("applied");
        let bells: Vec<u64> = drained(&mut store, &subscription)
            .into_iter()
            .filter_map(|observation| match observation {
                Observation::Signalled { signal, fields, .. } if signal == "bell" => match fields.get("count") {
                    Some(Value::Uint(count)) => Some(*count),
                    other => panic!("the bell carries a count, not {other:?}"),
                },
                _ => None,
            })
            .collect();
        assert_eq!(bells, vec![1], "one ring, one signal, carrying the count");
        store.apply(&state).expect("applied again");
        assert_eq!(
            drained(&mut store, &subscription)
                .into_iter()
                .filter(|observation| matches!(observation, Observation::Signalled { signal, .. } if signal == "bell"))
                .count(),
            0,
            "an unchanged count raises nothing"
        );
        state = state.with_bells(3);
        store.apply(&state).expect("applied");
        assert_eq!(store.bells(), 3, "a gap is caught up, not dropped");
    }

    /// The state a `lock_state_changed` signal carried, with its revision, in the order raised.
    fn lock_changes(observations: &[Observation]) -> Vec<(String, u64)> {
        observations
            .iter()
            .filter_map(|observation| match observation {
                Observation::Signalled { signal, fields, .. } if signal == "lock_state_changed" => {
                    match (fields.get("state"), fields.get("revision")) {
                        (Some(Value::Text(state)), Some(Value::Uint(revision))) => Some((state.clone(), *revision)),
                        other => panic!("the lock change carries a state and a revision, not {other:?}"),
                    }
                }
                _ => None,
            })
            .collect()
    }

    fn session_property(store: &SessionSync, property: &str) -> Value {
        store
            .graph()
            .object(store.session())
            .and_then(|live| live.property(property))
            .cloned()
            .unwrap_or_else(|| panic!("the session object has no `{property}`"))
    }

    /// The backend is empty until the compositor names it, and then reads back exactly what it was told.
    #[test]
    fn the_backend_is_published_once_the_compositor_names_it() {
        let mut store = store();
        assert_eq!(session_property(&store, "backend"), Value::Text(String::new()));
        store.set_backend("nested");
        assert_eq!(session_property(&store, "backend"), Value::Text("nested".to_owned()));
    }

    /// The configuration file is empty until the compositor names it, and then reads back exactly what it was told.
    #[test]
    fn the_config_file_is_published_once_the_compositor_names_it() {
        let mut store = store();
        assert_eq!(session_property(&store, "config_file"), Value::Text(String::new()));
        store.set_config_file("/dev/project/dev.kdl");
        assert_eq!(
            session_property(&store, "config_file"),
            Value::Text("/dev/project/dev.kdl".to_owned())
        );
    }

    /// The session publishes its lock state with a revision that advances on each change,
    /// and announces each change once with the revision it published. Before the first
    /// snapshot the revision is zero and the state is not available.
    #[test]
    fn the_lock_state_is_published_with_a_revision() {
        use gnoblin_wayland::LockState;

        let mut store = store();
        assert_eq!(session_property(&store, "lock_available"), Value::Bool(false));
        assert_eq!(session_property(&store, "lock_revision"), Value::Uint(0));

        let subscription = store.subscribe(Filter::All);
        let unlocked = snapshot(Vec::new(), None);
        store.apply(&unlocked).expect("applied");
        assert_eq!(session_property(&store, "lock_available"), Value::Bool(true));
        assert_eq!(
            session_property(&store, "lock_state"),
            Value::Text("unlocked".to_owned())
        );
        assert_eq!(session_property(&store, "lock_revision"), Value::Uint(1));
        assert_eq!(
            lock_changes(&drained(&mut store, &subscription)),
            vec![("unlocked".to_owned(), 1)]
        );

        store.apply(&unlocked).expect("applied again");
        assert_eq!(
            lock_changes(&drained(&mut store, &subscription)),
            Vec::new(),
            "an unchanged state raises nothing"
        );
        assert_eq!(session_property(&store, "lock_revision"), Value::Uint(1));

        let states = [
            (LockState::Locking, "covering"),
            (LockState::Locked, "locked"),
            (LockState::Unlocking, "covering"),
            (LockState::CoverFailed, "failsafe"),
            (LockState::Unlocked, "unlocked"),
        ];
        for (index, (state, name)) in states.into_iter().enumerate() {
            let revision = u64::try_from(index).expect("a small index") + 2;
            store.apply(&unlocked.clone().with_lock_state(state)).expect("applied");
            assert_eq!(
                lock_changes(&drained(&mut store, &subscription)),
                vec![(name.to_owned(), revision)],
                "{state:?} is announced as {name} at revision {revision}"
            );
            assert_eq!(session_property(&store, "lock_state"), Value::Text(name.to_owned()));
            assert_eq!(session_property(&store, "lock_revision"), Value::Uint(revision));
        }
    }

    #[test]
    fn a_new_window_carries_every_declared_property() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(10, 20, 300, 200))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.window");
        assert_eq!(view.property("id"), Some(&Value::Uint(1)));
        assert_eq!(view.property("title"), Some(&Value::Text("Editor".to_owned())));
        assert_eq!(
            view.property("app_id"),
            Some(&Value::Text("org.gnoblin.Test".to_owned()))
        );
        assert_eq!(view.property("focused"), Some(&Value::Bool(true)));
        assert_eq!(view.property("x"), Some(&Value::Int(10)));
        assert_eq!(view.property("y"), Some(&Value::Int(20)));
        assert_eq!(view.property("width"), Some(&Value::Uint(300)));
        assert_eq!(view.property("height"), Some(&Value::Uint(200)));
    }

    #[test]
    fn geometry_keeps_a_negative_origin_and_unsigned_extents() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(-5, 7, 200, 150))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.window");
        assert_eq!(view.property("x"), Some(&Value::Int(-5)));
        assert_eq!(view.property("y"), Some(&Value::Int(7)));
        assert_eq!(view.property("width"), Some(&Value::Uint(200)));
        assert_eq!(view.property("height"), Some(&Value::Uint(150)));
    }

    #[test]
    fn a_window_publishes_the_pid_of_its_client() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        let mut known = window(1, "Editor", true, Rect::new(0, 0, 200, 150));
        known.pid = Some(4242);
        store
            .apply(&snapshot(vec![known], Some(WindowId::new(1))))
            .expect("applied");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.window");
        assert_eq!(view.property("pid"), Some(&Value::Uint(4242)));
    }

    #[test]
    fn a_window_without_a_known_client_publishes_pid_zero_not_a_guess() {
        let mut store = store();
        let subscription = store.subscribe(Filter::All);
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(0, 0, 200, 150))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let observations = drained(&mut store, &subscription);
        let view = opened(&observations, "gnoblin.window");
        assert_eq!(view.property("pid"), Some(&Value::Uint(0)));
    }

    #[test]
    fn a_pid_that_appears_or_disappears_publishes_as_a_change() {
        let mut store = store();
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(0, 0, 200, 150))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let subscription = store.subscribe(Filter::All);
        let mut known = window(1, "Editor", true, Rect::new(0, 0, 200, 150));
        known.pid = Some(777);
        store
            .apply(&snapshot(vec![known], Some(WindowId::new(1))))
            .expect("applied");
        let changed: Vec<(String, Value)> = drained(&mut store, &subscription)
            .into_iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, value, .. } => Some((property, value)),
                _ => None,
            })
            .collect();
        assert!(
            changed.contains(&("pid".to_owned(), Value::Uint(777))),
            "the pid arrives once the client is known, got {changed:?}"
        );
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(0, 0, 200, 150))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let changed: Vec<(String, Value)> = drained(&mut store, &subscription)
            .into_iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, value, .. } => Some((property, value)),
                _ => None,
            })
            .collect();
        assert!(
            changed.contains(&("pid".to_owned(), Value::Uint(0))),
            "a lost client reads as 0 again, got {changed:?}"
        );
    }

    #[test]
    fn a_moved_window_publishes_the_rectangle_and_the_focus_it_lost() {
        let mut store = store();
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(0, 0, 200, 150))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let subscription = store.subscribe(Filter::All);
        store
            .apply(&snapshot(
                vec![
                    window(1, "Editor", false, Rect::new(40, 0, 200, 150)),
                    window(2, "Terminal", true, Rect::new(400, 0, 200, 150)),
                ],
                Some(WindowId::new(2)),
            ))
            .expect("applied");
        let observations = drained(&mut store, &subscription);
        let changed: Vec<(String, Value)> = observations
            .iter()
            .filter_map(|observation| match observation {
                Observation::Changed { property, value, .. } => Some((property.clone(), value.clone())),
                _ => None,
            })
            .collect();
        assert!(
            changed.contains(&("x".to_owned(), Value::Int(40))),
            "the move is a diff, got {changed:?}"
        );
        assert!(
            changed.contains(&("focused".to_owned(), Value::Bool(false))),
            "the first window lost focus, got {changed:?}"
        );
        // The window that took focus is new, so its `focused` arrives with its
        // `opened` rather than as a separate diff.
        let terminal = opened(&observations, "gnoblin.window");
        assert_eq!(terminal.property("title"), Some(&Value::Text("Terminal".to_owned())));
        assert_eq!(terminal.property("focused"), Some(&Value::Bool(true)));
        assert!(
            observations
                .iter()
                .filter(|observation| matches!(observation, Observation::Opened { .. }))
                .count()
                == 1,
            "one window opened, got {observations:#?}"
        );
    }

    #[test]
    fn a_window_that_disappears_closes_its_object_once() {
        let mut store = store();
        store
            .apply(&snapshot(
                vec![window(1, "Editor", true, Rect::new(0, 0, 200, 150))],
                Some(WindowId::new(1)),
            ))
            .expect("applied");
        let object = store.windows().next().expect("the window object").1;
        let subscription = store.subscribe(Filter::Object(object));
        store.apply(&snapshot(Vec::new(), None)).expect("applied");
        let closed = drained(&mut store, &subscription)
            .into_iter()
            .filter(|observation| matches!(observation, Observation::Closed { .. }))
            .count();
        assert_eq!(closed, 1, "closed arrives exactly once");
        assert_eq!(store.window_of(object), None, "the mapping is gone");
        assert!(
            store.graph().object(object).is_none(),
            "the object is gone from the graph"
        );
    }

    #[test]
    fn a_window_object_is_found_by_its_identity() {
        let mut store = store();
        store
            .apply(&snapshot(
                vec![
                    window(7, "Editor", true, Rect::new(0, 0, 200, 150)),
                    window(9, "Terminal", false, Rect::new(400, 0, 200, 150)),
                ],
                Some(WindowId::new(7)),
            ))
            .expect("applied");
        let (window, object) = store.windows().next().expect("a window object");
        assert_eq!(window, WindowId::new(7));
        assert_eq!(store.window_of(object), Some(WindowId::new(7)));
        assert_eq!(store.window_of(store.session()), None, "the session is not a window");
    }

    #[test]
    fn a_refused_write_names_its_object_and_does_not_hide_the_others() {
        let mut store = store();
        store
            .apply(&snapshot(
                vec![
                    window(7, "one", true, Rect::default()),
                    window(8, "two", false, Rect::default()),
                ],
                Some(WindowId::new(7)),
            ))
            .expect("applied");
        // Close window 7's object behind the store's back, so its next write is refused.
        let broken = store.windows.get(&WindowId::new(7)).expect("published").object;
        store.graph_mut().close(broken).expect("closed");

        let error = store
            .apply(&snapshot(
                vec![
                    window(7, "renamed", true, Rect::default()),
                    window(8, "renamed too", false, Rect::default()),
                ],
                Some(WindowId::new(7)),
            ))
            .expect_err("the closed object refuses its write");
        let failures = error.failures();
        assert_eq!(failures.len(), 1, "only the broken object fails: {error}");
        assert_eq!(failures[0].kind(), "window");
        assert_eq!(failures[0].id(), 7, "the failure names the object that refused");
        assert!(
            error.to_string().starts_with("window 7:"),
            "the message names it: {error}"
        );

        // The healthy window still published its change.
        let healthy = store.windows.get(&WindowId::new(8)).expect("still published");
        assert_eq!(healthy.title, "renamed too", "one refusal must not hide the rest");
    }

    /// The tree's `window` nodes are the composer's projection of the same windows, and its names are held to the
    /// schema the same way: each property the composer uses on a class is one the catalog this process serves declares
    /// on that class, so a rename in the schema fails here until `gnoblin_backend::render::compose::member` follows it.
    #[test]
    fn the_composers_tree_members_are_the_schemas() {
        use gnoblin_backend::render::compose::member;
        use gnoblin_render::transaction::ClassInfo;

        let classes = gnoblin_render::tree_classes::TreeClasses::new(crate::schema::catalog().expect("the schema"))
            .expect("the tree namespace");
        for (class, keys) in member::WRITTEN {
            assert!(classes.has_class(class), "the tree schema has no class {class}");
            for key in keys.iter().chain(member::node::ALL) {
                assert!(
                    classes.property(class, key).is_some(),
                    "the tree schema's {class} has no property {key}"
                );
            }
        }
    }
}

/// Every object the last `apply` could not publish, with the object's kind and id.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishError {
    failures: Vec<PublishFailure>,
}

impl PublishError {
    /// The failures, in the order the snapshot reached them.
    #[must_use]
    pub fn failures(&self) -> &[PublishFailure] {
        &self.failures
    }
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, failure) in self.failures.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{failure}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PublishError {}

/// One object that failed to publish.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishFailure {
    kind: &'static str,
    id: u64,
    error: ModelError,
}

impl PublishFailure {
    fn new(kind: &'static str, id: u64, error: ModelError) -> Self {
        Self { kind, id, error }
    }

    /// The kind of object that failed: `window`, `output` or `workspace`.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// The id of the object that failed, as the snapshot names it.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The model's reason for refusing the write.
    #[must_use]
    pub fn error(&self) -> &ModelError {
        &self.error
    }
}

impl fmt::Display for PublishFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.kind, self.id, self.error)
    }
}
