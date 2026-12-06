//! Per-client access to the privileged globals.
//!
//! The plan's safety table states the rule this module performs: "Access is decided
//! per client, not only per global. Sandboxed clients (`wp_security_context_v1`) do
//! not see screencopy, data-control, layer-shell or foreign-toplevel management
//! unless policy allows it".
//!
//! ## Why a roster rather than a flag
//!
//! A global in Wayland is advertised by the registry, once, to everybody, unless the
//! compositor answers the registry question per connection. Smithay's protocol states
//! that need this take a filter closure (`new_with_filter`), and the compositor's own
//! globals implement [`AccessPolicy`] through `GlobalDispatch2::can_view`, so the
//! decision has exactly one shape: given a connection and a global, may that
//! connection bind it.
//!
//! A connection's role is recorded when the connection is accepted, not inferred from
//! a request later, because every request arrives *after* the registry answer and
//! could therefore only be refused, never hidden. The compositor marks its own clients
//! trusted, the guardian's capture clients view and the privileged socket's connections
//! privileged; every other connection is an
//! application, and what an application sees is its access profile's answer: the
//! `access { profile "NAME" { allow …; deny … } }` globs of the configuration, by
//! interface name, for every global including the core ones. An application with no
//! profile sees only the globals that were never privileged.
//!
//! ## Failure modes first
//!
//! 1. **A privileged global leaks to a sandboxed client.** Sandboxing is a denial no
//!    other role can override: `a_sandboxed_client_sees_no_privileged_global` in
//!    `tests/access.rs`.
//! 2. **A global is advertised to a client that never earned it.** An unknown
//!    connection is unprivileged, which is the safe default rather than a privileged
//!    one: `an_unprivileged_client_sees_no_privileged_global` and the `decide` unit
//!    tests at the bottom of this module.
//! 3. **A disabled global is still visible.** Protocol gating is an earlier answer than
//!    the roster's: [`Global::is_advertised`] says whether the configuration kept the
//!    global at all, so a session with data-control turned off advertises it to
//!    nobody, privileged or not.
//! 4. **A trusted mark outlives the connection it was given to.** The record is kept
//!    alive by the connection's own client data ([`Registration`]), so it is dropped
//!    with the connection: a recycled identity cannot inherit a role.
//! 5. **The view role reaches a core global.** Core globals (`wl_compositor`, `xdg_wm_base`,
//!    `ext_session_lock_manager_v1`, `wl_seat`, …) carry no per-global filter, so
//!    the `view` role is narrowed by interface name at the one place every global is
//!    dispatched, `GlobalDispatch::can_view` on the state (`src/dispatch.rs`): a global whose
//!    interface is not in [`VIEW_INTERFACES`] is not advertised to it and a guessed bind is
//!    refused by the backend. `a_view_role_client_sees_only_the_capture_globals` and
//!    `a_view_role_client_cannot_bind_a_hidden_global_by_name` in `tests/view_source.rs`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use smithay::reexports::wayland_server::backend::ClientId as ClientKey;

use crate::log;

/// The privileged globals this crate serves.
///
/// Each name is one registry global whose clients act on other clients' surfaces,
/// their content or their keyboard input, which is what makes per-client access a
/// requirement rather than a nicety.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Global {
    /// `zwlr_layer_shell_v1`: a bar or a dock places itself over every application.
    LayerShell,
    /// `zwlr_foreign_toplevel_manager_v1`: a taskbar lists and controls every window.
    ForeignToplevelManagement,
    /// `ext_foreign_toplevel_list_v1`: the read-only half of the same list.
    ForeignToplevelList,
    /// `ext_data_control_manager_v1`: a clipboard manager reads every selection.
    DataControl,
    /// `zwlr_data_control_manager_v1`: the wlroots spelling of the same capability.
    WlrDataControl,
    /// `zwlr_screencopy_manager_v1`: a client reads every other client's pixels.
    Screencopy,
    /// `ext_image_copy_capture_manager_v1` and the two capture-source managers that name
    /// what it copies. They are one capability, so they are one global here.
    ImageCopyCapture,
    /// `zwp_input_method_manager_v2`: an input method reads every keystroke in the
    /// session and types into its focus.
    InputMethod,
    /// `zwp_virtual_keyboard_manager_v1`: a client that types into whatever has focus.
    VirtualKeyboard,
    /// `ext_background_effect_manager_v1`: a client asks for a blur behind its own
    /// surface. It reads nothing outside that surface, so every client may use it.
    BackgroundEffect,
    /// `zwlr_gamma_control_manager_v1`: a client rewrites an output's colour ramps, which
    /// changes what every window on that output looks like.
    GammaControl,
    /// `zwlr_output_power_manager_v1`: a client turns an output off and on.
    OutputPower,
    /// `zwlr_output_manager_v1`: a client reads the outputs and asks for a new layout.
    OutputManagement,
    /// `gnoblin_view_source_manager_v1`: a client takes a capture source for a View and
    /// so reads that View's pixels. Only the owner's privileged connection sees it: a
    /// trusted service does not get another View's pixels.
    ViewSource,
    /// `zwlr_virtual_pointer_manager_v1`: a client that moves, clicks and scrolls the session's pointer,
    /// which acts on every other client's windows and on the plugin's own nodes.
    VirtualPointer,
    /// `ext_workspace_manager_v1`: a client reads the session's workspaces.
    Workspace,
}

impl Global {
    /// Whether this global needs a privileged connection to see it.
    ///
    /// The default answer is yes, which is the safe direction: a global a lane adds
    /// without thinking about it is hidden from applications rather than leaked to
    /// them. An unprivileged global — one every application legitimately needs, such
    /// as an idle-notify or an input-method manager — says so here and
    /// [`decide`] then admits every role that is not sandboxed.
    #[must_use]
    pub const fn is_privileged(self) -> bool {
        match self {
            Self::LayerShell
            | Self::ForeignToplevelManagement
            | Self::ForeignToplevelList
            | Self::DataControl
            | Self::WlrDataControl
            | Self::Screencopy
            | Self::ImageCopyCapture
            | Self::GammaControl
            | Self::OutputPower
            | Self::OutputManagement
            | Self::ViewSource
            | Self::VirtualPointer
            | Self::Workspace => true,
            // The seat's privileged halves are how an input method and an on-screen
            // keyboard are implemented: the method is a process the session runs, and the
            // virtual keyboard is what an on-screen keyboard or an accessibility tool
            // binds. An ordinary application must reach both, which is what the
            // configuration documents for them, and a sandbox is still denied by
            // [`decide`] because it is denied everything.
            Self::InputMethod | Self::VirtualKeyboard | Self::BackgroundEffect => false,
        }
    }

    /// The name a log line and a test use, which is the protocol's own.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LayerShell => "zwlr_layer_shell_v1",
            Self::ForeignToplevelManagement => "zwlr_foreign_toplevel_manager_v1",
            Self::ForeignToplevelList => "ext_foreign_toplevel_list_v1",
            Self::DataControl => "ext_data_control_manager_v1",
            Self::WlrDataControl => "zwlr_data_control_manager_v1",
            Self::Screencopy => "zwlr_screencopy_manager_v1",
            Self::ImageCopyCapture => "ext_image_copy_capture_manager_v1",
            Self::ViewSource => "gnoblin_view_source_manager_v1",
            Self::InputMethod => "zwp_input_method_manager_v2",
            Self::VirtualKeyboard => "zwp_virtual_keyboard_manager_v1",
            Self::BackgroundEffect => "ext_background_effect_manager_v1",
            Self::GammaControl => "zwlr_gamma_control_manager_v1",
            Self::OutputPower => "zwlr_output_power_manager_v1",
            Self::OutputManagement => "zwlr_output_manager_v1",
            Self::VirtualPointer => "zwlr_virtual_pointer_manager_v1",
            Self::Workspace => "ext_workspace_manager_v1",
        }
    }

    /// Every global this crate serves.
    pub const ALL: [Self; 16] = [
        Self::LayerShell,
        Self::ForeignToplevelManagement,
        Self::ForeignToplevelList,
        Self::DataControl,
        Self::WlrDataControl,
        Self::Screencopy,
        Self::ImageCopyCapture,
        Self::ViewSource,
        Self::InputMethod,
        Self::VirtualKeyboard,
        Self::BackgroundEffect,
        Self::GammaControl,
        Self::OutputPower,
        Self::OutputManagement,
        Self::VirtualPointer,
        Self::Workspace,
    ];

    /// Every registry interface this global is advertised as: one name, except image copy capture, whose two
    /// source managers are part of the same capability.
    #[must_use]
    pub const fn interfaces(self) -> &'static [&'static str] {
        match self {
            Self::ImageCopyCapture => &[
                "ext_image_copy_capture_manager_v1",
                "ext_output_image_capture_source_manager_v1",
                "ext_foreign_toplevel_image_capture_source_manager_v1",
            ],
            Self::LayerShell => &["zwlr_layer_shell_v1"],
            Self::ForeignToplevelManagement => &["zwlr_foreign_toplevel_manager_v1"],
            Self::ForeignToplevelList => &["ext_foreign_toplevel_list_v1"],
            Self::DataControl => &["ext_data_control_manager_v1"],
            Self::WlrDataControl => &["zwlr_data_control_manager_v1"],
            Self::Screencopy => &["zwlr_screencopy_manager_v1"],
            Self::ViewSource => &["gnoblin_view_source_manager_v1"],
            Self::InputMethod => &["zwp_input_method_manager_v2"],
            Self::VirtualKeyboard => &["zwp_virtual_keyboard_manager_v1"],
            Self::BackgroundEffect => &["ext_background_effect_manager_v1"],
            Self::GammaControl => &["zwlr_gamma_control_manager_v1"],
            Self::OutputPower => &["zwlr_output_power_manager_v1"],
            Self::OutputManagement => &["zwlr_output_manager_v1"],
            Self::VirtualPointer => &["zwlr_virtual_pointer_manager_v1"],
            Self::Workspace => &["ext_workspace_manager_v1"],
        }
    }

    /// The global advertised as `interface`, if this crate serves one.
    #[must_use]
    pub fn of_interface(interface: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|global| global.interfaces().contains(&interface))
    }

    /// Whether the session's configuration kept this global at all.
    ///
    /// The configuration is the whole session's answer, so a disabled global is
    /// advertised to nobody and this check comes before any per-client one.
    ///
    /// A Gnoblin-owned global has no configuration name: its audience is one role,
    /// not the session, so the roster is the whole answer and a configuration
    /// cannot hide it from the connection that was started for it.
    #[must_use]
    pub fn is_advertised(self, protocols: &gnoblin_config::Protocols) -> bool {
        let protocol = match self {
            Self::LayerShell => gnoblin_config::Protocol::WlrLayerShell,
            Self::ForeignToplevelManagement => gnoblin_config::Protocol::WlrForeignToplevelManagement,
            Self::ForeignToplevelList => gnoblin_config::Protocol::ExtForeignToplevelList,
            // The schema has one data-control name and it covers the family: a session
            // that turns data-control off means both spellings.
            Self::DataControl | Self::WlrDataControl => gnoblin_config::Protocol::ExtDataControl,
            Self::Screencopy => gnoblin_config::Protocol::WlrScreencopy,
            Self::ImageCopyCapture => gnoblin_config::Protocol::ExtImageCopyCapture,
            Self::BackgroundEffect => gnoblin_config::Protocol::ExtBackgroundEffectV1,
            Self::GammaControl => gnoblin_config::Protocol::WlrGammaControl,
            Self::OutputPower => gnoblin_config::Protocol::WlrOutputPowerManagement,
            Self::OutputManagement => gnoblin_config::Protocol::WlrOutputManagement,
            Self::ViewSource => return true,
            // The schema has no switch for the seat's privileged halves: an input method
            // and a virtual keyboard are always on offer to a connection that earned
            // them, which is the roster's decision and not the document's.
            Self::InputMethod | Self::VirtualKeyboard => return true,
            // These two have an audience of their own and no configuration name: the roster is the whole
            // answer, as it is for the seat's two halves.
            Self::VirtualPointer | Self::Workspace => return true,
        };
        protocols.toggles.get(&protocol).copied().unwrap_or(true)
    }
}

/// What a connection has earned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientRole {
    /// Connected on the session's own socket with no other qualification.
    #[default]
    Unprivileged,
    /// Marked by the compositor as one of its own clients: the runtime, a service role
    /// or a plugin it started.
    Trusted,
    /// Connected on the privileged socket, which is how the session's own processes
    /// reach the controls an application must not have.
    Privileged,
    /// A capture client that reads Views for the owner: a connection the guardian made for it, or a process promised
    /// the role by pid before spawn. Its authority is capture only, and its access profile is not consulted: it sees
    /// the interfaces in [`VIEW_INTERFACES`] and no other global, core or privileged.
    View,
    /// Accepted for an application sandbox through `wp_security_context_v1`.
    Sandboxed,
}

/// The registry interfaces the `view` role may see, and so the only globals it can bind.
///
/// `wl_shm` is what a capture client allocates its destination buffers from, and
/// `gnoblin_view_source_manager_v1` names the View it reads. `ext_image_copy_capture_manager_v1`
/// copies a source into that buffer. The two other capture-source managers
/// (`ext_output_image_capture_source_manager_v1` and
/// `ext_foreign_toplevel_image_capture_source_manager_v1`) are *not* here: they name an output or
/// another client's window as a source, which a View reader has no business reading. Everything
/// else — the compositor, the seat, the outputs, `xdg_wm_base`, the session lock, the layer
/// plugin, the data device, input emulation — is hidden, so a global added later is invisible to
/// this role until someone adds its name here on purpose.
pub const VIEW_INTERFACES: [&str; 3] = [
    "wl_shm",
    "ext_image_copy_capture_manager_v1",
    "gnoblin_view_source_manager_v1",
];

impl ClientRole {
    /// The name a log line and a test use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unprivileged => "unprivileged",
            Self::Trusted => "trusted",
            Self::Privileged => "privileged",
            Self::View => "view",
            Self::Sandboxed => "sandboxed",
        }
    }
}

/// Whether `interface` is the name of a global [`Global::is_privileged`] claims.
#[must_use]
pub fn is_privileged_interface(interface: &str) -> bool {
    Global::of_interface(interface).is_some_and(Global::is_privileged)
}

/// Whether the glob `pattern` matches all of `text`: `*` is any run of characters, `?` one character, every other
/// character itself.
#[must_use]
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    // The classic two-pointer match with one backtrack point: linear in practice, no recursion.
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == '?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    p = star_p + 1;
                    t = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// One access profile: the interface-name globs a connection of the profile may see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// A global is visible when one of these matches its interface name...
    pub allow: Vec<String>,
    /// ...and none of these does.
    pub deny: Vec<String>,
}

impl Profile {
    /// The profile the configuration's `profile` entry describes.
    #[must_use]
    pub fn from_config(profile: &gnoblin_config::AccessProfile) -> Self {
        Self {
            allow: profile.allow.clone().unwrap_or_default(),
            deny: profile.deny.clone().unwrap_or_default(),
        }
    }

    /// Whether a connection of this profile sees the global advertised as `interface`.
    #[must_use]
    pub fn sees(&self, interface: &str) -> bool {
        self.allow.iter().any(|glob| glob_matches(glob, interface))
            && !self.deny.iter().any(|glob| glob_matches(glob, interface))
    }
}

/// The `allow` globs of the shipped `app` profile: the ordinary protocols, named one by one, and no deny list.
///
/// Fail closed: a privileged protocol added later matches none of these unless someone adds it here on purpose,
/// which `the_shipped_app_profile_sees_no_privileged_global` catches.
pub const APP_PROFILE_ALLOW: &[&str] = &[
    "wl_*",
    "xdg_*",
    "zxdg_*",
    "wp_alpha_modifier_v1",
    "wp_color_representation_manager_v1",
    "wp_color_manager_v1",
    "wp_single_pixel_buffer_manager_v1",
    "wp_content_type_manager_v1",
    "wp_fifo_manager_v1",
    "wp_fractional_scale_manager_v1",
    "wp_tearing_control_manager_v1",
    "wp_presentation",
    "wp_viewporter",
    "wp_cursor_shape_manager_v1",
    "wp_linux_drm_syncobj_manager_v1",
    "wp_commit_timing_manager_v1",
    "wp_security_context_manager_v1",
    "zwp_pointer_gestures_v1",
    "zwp_relative_pointer_manager_v1",
    "zwp_idle_inhibit_manager_v1",
    "zwp_primary_selection_device_manager_v1",
    "zwp_keyboard_shortcuts_inhibit_manager_v1",
    "zwp_pointer_constraints_v1",
    "zwp_text_input_manager_v3",
    "zwp_linux_dmabuf_v1",
    "zwp_tablet_manager_v2",
    "ext_idle_notifier_v1",
    "ext_background_effect_manager_v1",
    "org_kde_kwin_server_decoration_manager",
    "org_kde_kwin_appmenu_manager",
];

/// The decision for one connection and one registry interface.
///
/// A pure function so the rule can be read and tested without a session: the view role
/// earns only what it was started for, a trusted service everything but the owner's
/// view-source global, the privileged socket everything, a sandbox no global this crate serves, and
/// an application what its profile allows or, with no profile, exactly the globals [`Global::is_privileged`]
/// does not claim.
#[must_use]
pub fn decide(role: ClientRole, profile: Option<&Profile>, interface: &str) -> bool {
    match role {
        ClientRole::View => VIEW_INTERFACES.contains(&interface),
        ClientRole::Trusted => interface != Global::ViewSource.as_str(),
        ClientRole::Privileged => true,
        ClientRole::Sandboxed => Global::of_interface(interface).is_none(),
        ClientRole::Unprivileged => profile.map_or_else(
            || !is_privileged_interface(interface),
            |profile| profile.sees(interface),
        ),
    }
}

/// A decision procedure for which globals a connection may see.
///
/// The compositor's own globals answer through this, which is what lets a caller
/// replace the roster with a policy of its own without a second code path.
///
/// **A filter runs inside that client's own dispatch.** `GlobalDispatch2::can_view` is
/// called while the backend holds the client's state locked, so a policy that answers by
/// asking the backend about the client — `Client::get_credentials`, a resource lookup —
/// re-enters that lock and deadlocks the loop for every client on it. The roster is a
/// lock over a map for exactly this reason: a decision must be answerable from what the
/// compositor already recorded, never from a call back into the connection.
///
/// The signature is the rule made mechanical: [`allows`](AccessPolicy::allows) takes a
/// [`ClientKey`] and nothing else, so a policy has no client to query, and a later editor
/// would have to change this trait to break it. `tests/access.rs` guards the same rule from
/// the outside with
/// `a_filtered_registry_round_trip_does_not_deadlock`, which fails a stalled round trip
/// after five seconds instead of hanging the suite.
pub trait AccessPolicy: Send + Sync + 'static {
    /// Whether the connection `client` may bind `global`.
    fn allows(&self, client: &ClientKey, global: Global) -> bool;
}

/// What the roster holds for one connection.
#[derive(Clone, Debug)]
struct Membership {
    /// What the connection is.
    role: ClientRole,
    /// The access profile the connection was given, by name. `None`, or a name the configuration no longer has,
    /// means the globals that were never privileged.
    profile: Option<Arc<str>>,
    /// The connection's number in this session, handed out in accept order.
    number: u32,
}

/// The session's roster of connections and what each of them is.
///
/// Shared through an [`std::sync::Arc`] between the state, which records roles, and the
/// global filters, which are created before the state exists and are asked when a
/// client reads the registry.
#[derive(Debug, Default)]
pub struct Access {
    connections: Mutex<HashMap<ClientKey, Membership>>,
    /// The configuration's access profiles, by name. Always locked after `connections`, never before.
    profiles: Mutex<HashMap<String, Profile>>,
    /// Roles the compositor has promised to a process, before it connects.
    ///
    /// A view extension is spawned as an ordinary client of the
    /// session socket, and its registry answer is decided the moment the backend
    /// accepts it, which is before the compositor could look at the connection.
    /// The compositor therefore records the role against the process it started and
    /// [`Access::record`] picks it up on accept.
    promised: Mutex<HashMap<u32, ClientRole>>,
}

impl Access {
    /// An empty roster: every connection is unprivileged until it is recorded.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records what a connection is and gives it a number.
    ///
    /// A sandboxed connection stays sandboxed: the compositor decides a connection's
    /// role when it accepts the connection, so the only thing a later mark can do is
    /// refine an unprivileged one.
    pub fn record(&self, client: &ClientKey, role: ClientRole) {
        let mut connections = self.connections();
        if connections
            .get(client)
            .is_some_and(|record| record.role == ClientRole::Sandboxed)
            && role != ClientRole::Sandboxed
        {
            log::debug!(area = "access", client = ?client,
                refused = role.as_str(),
                "a sandboxed connection keeps its sandbox"
            );
            return;
        }
        let number = connections.get(client).map_or_else(
            || {
                // Numbers start at one so an unknown connection's zero is not a
                // plausible number any real connection holds.
                u32::try_from(connections.len())
                    .unwrap_or(u32::MAX - 1)
                    .saturating_add(1)
            },
            |record| record.number,
        );
        log::debug!(area = "access", client = ?client, role = role.as_str(), number, "recorded");
        let profile = connections.get(client).and_then(|record| record.profile.clone());
        connections.insert(client.clone(), Membership { role, profile, number });
    }

    /// Gives a connection the access profile `profile`, or takes its profile away.
    ///
    /// The profile is named, not copied, so a configuration that changes the profile changes what the connection sees.
    pub fn assign(&self, client: &ClientKey, profile: Option<&str>) {
        let mut connections = self.connections();
        if let Some(record) = connections.get_mut(client) {
            log::debug!(area = "access", client = ?client, profile, "profile assigned");
            record.profile = profile.map(Arc::from);
        }
    }

    /// The name of the access profile a connection holds.
    #[must_use]
    pub fn profile_of(&self, client: &ClientKey) -> Option<Arc<str>> {
        self.connections().get(client).and_then(|record| record.profile.clone())
    }

    /// Replaces the configuration's access profiles. The caller tells each connection's registry what changed.
    pub fn set_profiles(&self, profiles: HashMap<String, Profile>) {
        log::debug!(area = "access", profiles = profiles.len(), "profiles replaced");
        *self.profiles.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = profiles;
    }

    /// Every recorded connection.
    #[must_use]
    pub fn clients(&self) -> Vec<ClientKey> {
        self.connections().keys().cloned().collect()
    }

    /// Promises a role to the process `pid`, which is how a spawned extension
    /// earns its one global.
    ///
    /// A promise is keyed by process, so it applies to that process's next
    /// connection. It never upgrades a sandbox: [`Access::record`] keeps a sandboxed
    /// connection sandboxed whatever a promise says.
    pub fn promise(&self, pid: u32, role: ClientRole) {
        log::debug!(area = "access", pid, role = role.as_str(), "promised");
        self.promised
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, role);
    }

    /// The role promised to a process, if any.
    #[must_use]
    pub fn promised(&self, pid: u32) -> Option<ClientRole> {
        self.promised
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .copied()
    }

    /// Forgets a connection that disconnected.
    pub fn forget(&self, client: &ClientKey) {
        if self.connections().remove(client).is_some() {
            log::debug!(area = "access", client = ?client, "forgotten");
        }
    }

    /// What a connection is.
    #[must_use]
    pub fn role(&self, client: &ClientKey) -> ClientRole {
        self.connections()
            .get(client)
            .map_or(ClientRole::Unprivileged, |record| record.role)
    }

    /// The connection's session number, or zero when it is not recorded.
    ///
    /// Zero is never a real number, so a caller can tell "unknown connection" from
    /// "the first connection of the session".
    #[must_use]
    pub fn number(&self, client: &ClientKey) -> u32 {
        self.connections().get(client).map_or(0, |record| record.number)
    }

    /// Whether a connection may bind a global: the decision for the global's own interface name.
    #[must_use]
    pub fn allows(&self, client: &ClientKey, global: Global) -> bool {
        self.allows_interface(client, global.as_str())
    }

    /// Whether a connection may see the registry global whose interface is `interface`: [`decide`] for its role and
    /// the profile it holds. An unknown connection is an application with no profile.
    #[must_use]
    pub fn allows_interface(&self, client: &ClientKey, interface: &str) -> bool {
        let connections = self.connections();
        let Some(record) = connections.get(client) else {
            return decide(ClientRole::Unprivileged, None, interface);
        };
        let profiles = self.profiles.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let profile = record.profile.as_deref().and_then(|name| profiles.get(name));
        decide(record.role, profile, interface)
    }

    /// The roster, or an empty one if a panic poisoned it.
    ///
    /// A poisoned roster is a bug in this crate, not a reason to refuse every client
    /// for ever: the worst case of reading an empty roster is that a privileged client
    /// is treated as unprivileged, which hides a global rather than leaking one.
    fn connections(&self) -> std::sync::MutexGuard<'_, HashMap<ClientKey, Membership>> {
        self.connections.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl AccessPolicy for Access {
    fn allows(&self, client: &ClientKey, global: Global) -> bool {
        Self::allows(self, client, global)
    }
}

/// A connection's own claim on its roster entry.
///
/// Kept inside the client's data, which `wayland-server` drops when the connection
/// goes away: that is the one callback a client's disappearance reliably produces, so
/// this is what makes a role end exactly when the connection does.
#[derive(Debug)]
pub struct Registration {
    /// The roster that holds the entry.
    access: Arc<Access>,
    /// The connection's identity, recorded after the connection exists.
    client: Mutex<Option<ClientKey>>,
}

impl Registration {
    /// A registration for a connection that is about to be inserted.
    #[must_use]
    pub fn new(access: Arc<Access>) -> Self {
        Self {
            access,
            client: Mutex::new(None),
        }
    }

    /// Tells the registration which connection it belongs to.
    pub fn attach(&self, client: &ClientKey) {
        *self.client.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(client.clone());
    }

    /// Whether the connection this registration belongs to may see the registry global whose
    /// interface is `interface`: [`Access::allows_interface`].
    ///
    /// Answered from the roster alone, so it is safe inside a global filter. A registration
    /// not yet attached belongs to a connection with no recorded role: an application with no profile.
    #[must_use]
    pub fn allows_interface(&self, interface: &str) -> bool {
        let guard = self.client.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.as_ref().map_or_else(
            || decide(ClientRole::Unprivileged, None, interface),
            |client| self.access.allows_interface(client, interface),
        )
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let guard = self.client.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(client) = guard.as_ref() {
            self.access.forget(client);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{APP_PROFILE_ALLOW, ClientRole, Global, Profile, VIEW_INTERFACES, decide, glob_matches};

    fn sees(role: ClientRole, profile: Option<&Profile>, global: Global) -> bool {
        global
            .interfaces()
            .iter()
            .all(|interface| decide(role, profile, interface))
    }

    fn profile(allow: &[&str], deny: &[&str]) -> Profile {
        Profile {
            allow: allow.iter().map(|glob| (*glob).to_owned()).collect(),
            deny: deny.iter().map(|glob| (*glob).to_owned()).collect(),
        }
    }

    #[test]
    fn globs_match_whole_names() {
        assert!(glob_matches("*", "wl_compositor"));
        assert!(glob_matches("wl_*", "wl_compositor"));
        assert!(!glob_matches("wl_*", "zwl_compositor"));
        assert!(glob_matches("*foreign_toplevel*", "zwlr_foreign_toplevel_manager_v1"));
        assert!(glob_matches("wp_?iewporter", "wp_viewporter"));
        assert!(!glob_matches("wp_viewporter", "wp_viewporter_v2"));
        assert!(glob_matches("a*b*c", "aXXbYYc"));
        assert!(!glob_matches("a*b*c", "aXXbYY"));
        assert!(!glob_matches("", "a"));
        assert!(glob_matches("", ""));
    }

    #[test]
    fn the_shipped_app_profile_sees_no_privileged_global() {
        // Fail closed, stated as a test: every global that needs privilege, and the seat's two powerful halves,
        // are invisible to the shipped `app` profile. A privileged protocol whose name one of the app globs would
        // match fails here, so it cannot reach applications by accident.
        let app = profile(APP_PROFILE_ALLOW, &[]);
        for global in Global::ALL {
            if !global.is_privileged() && !matches!(global, Global::InputMethod | Global::VirtualKeyboard) {
                continue;
            }
            for interface in global.interfaces() {
                assert!(!app.sees(interface), "the app profile must not see {interface}");
            }
        }
        for ordinary in [
            "wl_compositor",
            "wl_seat",
            "xdg_wm_base",
            "wp_viewporter",
            "zwp_linux_dmabuf_v1",
        ] {
            assert!(app.sees(ordinary), "the app profile must see {ordinary}");
        }
    }

    #[test]
    fn allow_then_deny() {
        let desktop = profile(&["*"], &["zwlr_gamma*"]);
        assert!(desktop.sees("zwlr_layer_shell_v1"));
        assert!(!desktop.sees("zwlr_gamma_control_manager_v1"));
        assert!(
            !profile(&[], &[]).sees("wl_compositor"),
            "an empty profile sees nothing, core included"
        );
    }

    #[test]
    fn a_profile_decides_core_globals_too() {
        let narrow = profile(&["wl_shm"], &[]);
        assert!(decide(ClientRole::Unprivileged, Some(&narrow), "wl_shm"));
        assert!(!decide(ClientRole::Unprivileged, Some(&narrow), "wl_compositor"));
        assert!(!decide(ClientRole::Unprivileged, Some(&narrow), "xdg_wm_base"));
    }

    #[test]
    fn no_profile_means_exactly_the_globals_never_privileged() {
        for global in Global::ALL {
            assert_eq!(
                sees(ClientRole::Unprivileged, None, global),
                !global.is_privileged(),
                "{}",
                global.as_str()
            );
        }
        for core in ["wl_compositor", "xdg_wm_base", "ext_session_lock_manager_v1", "wl_seat"] {
            assert!(decide(ClientRole::Unprivileged, None, core), "{core}");
        }
    }

    #[test]
    fn a_profile_that_allows_everything_sees_every_privileged_global() {
        let all = profile(&["*"], &[]);
        for global in Global::ALL {
            assert!(
                sees(ClientRole::Unprivileged, Some(&all), global),
                "{}",
                global.as_str()
            );
        }
    }

    #[test]
    fn a_sandboxed_client_is_refused_every_served_global_and_keeps_the_core() {
        let all = profile(&["*"], &[]);
        for global in Global::ALL {
            assert!(!sees(ClientRole::Sandboxed, None, global), "{}", global.as_str());
            assert!(!sees(ClientRole::Sandboxed, Some(&all), global), "{}", global.as_str());
        }
        assert!(decide(ClientRole::Sandboxed, None, "wl_compositor"));
    }

    #[test]
    fn a_trusted_service_sees_everything_but_the_view_source_global() {
        for global in Global::ALL {
            assert_eq!(
                sees(ClientRole::Trusted, None, global),
                global != Global::ViewSource,
                "{}",
                global.as_str()
            );
        }
    }

    #[test]
    fn a_new_global_is_privileged_until_it_says_otherwise() {
        let unprivileged = [Global::InputMethod, Global::VirtualKeyboard, Global::BackgroundEffect];
        for global in Global::ALL {
            assert_eq!(
                global.is_privileged(),
                !unprivileged.contains(&global),
                "{} must opt out of privilege explicitly",
                global.as_str()
            );
        }
    }

    #[test]
    fn every_global_names_itself_first() {
        for global in Global::ALL {
            assert_eq!(global.interfaces()[0], global.as_str());
            for interface in global.interfaces() {
                assert_eq!(Global::of_interface(interface), Some(global));
            }
        }
    }

    #[test]
    fn the_default_role_is_the_one_that_grants_nothing() {
        assert_eq!(ClientRole::default(), ClientRole::Unprivileged);
    }

    #[test]
    fn the_view_role_sees_exactly_the_capture_interfaces() {
        assert_eq!(
            VIEW_INTERFACES,
            [
                "wl_shm",
                "ext_image_copy_capture_manager_v1",
                "gnoblin_view_source_manager_v1"
            ]
        );
        let all = profile(&["*"], &[]);
        for interface in VIEW_INTERFACES {
            assert!(decide(ClientRole::View, None, interface), "{interface}");
        }
        for interface in [
            "wl_compositor",
            "wl_seat",
            "xdg_wm_base",
            "ext_session_lock_manager_v1",
            "zwlr_layer_shell_v1",
            "ext_output_image_capture_source_manager_v1",
            "ext_foreign_toplevel_image_capture_source_manager_v1",
            "zwlr_screencopy_manager_v1",
            "a_global_nobody_has_named_yet",
        ] {
            assert!(!decide(ClientRole::View, None, interface), "{interface}");
            assert!(!decide(ClientRole::View, Some(&all), interface), "{interface}");
        }
    }

    #[test]
    fn the_data_control_family_shares_one_configuration_name() {
        let mut protocols = gnoblin_config::Protocols::default();
        protocols
            .toggles
            .insert(gnoblin_config::Protocol::ExtDataControl, false);
        assert!(!Global::DataControl.is_advertised(&protocols));
        assert!(!Global::WlrDataControl.is_advertised(&protocols));
    }

    #[test]
    fn an_unset_configuration_keeps_every_global() {
        let protocols = gnoblin_config::Protocols::default();
        for global in Global::ALL {
            assert!(global.is_advertised(&protocols), "{} defaults to on", global.as_str());
        }
    }

    #[test]
    fn a_disabled_protocol_is_not_advertised() {
        let mut protocols = gnoblin_config::Protocols::default();
        protocols.toggles.insert(gnoblin_config::Protocol::WlrLayerShell, false);
        assert!(!Global::LayerShell.is_advertised(&protocols));
        assert!(Global::ForeignToplevelList.is_advertised(&protocols));
    }
}
