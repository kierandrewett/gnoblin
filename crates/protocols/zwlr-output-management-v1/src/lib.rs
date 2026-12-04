//! XML protocol `wlr_output_management_unstable_v1` (`<protocol name="wlr_output_management_unstable_v1">`); interfaces served: `zwlr_output_manager_v1`.
//!
//! `zwlr_output_manager_v1` (version 4): a client reads the outputs and asks for a new layout.
//!
//! A manager announces one head per output, each with its modes, and a `done` event
//! carrying the configuration serial after every change. A client builds a configuration
//! against that serial: it enables or disables heads and sets a mode, position, transform,
//! scale or adaptive sync on each. `test` asks whether the host would accept the layout
//! and changes nothing; `apply` asks the compositor to make it so, through the same engine a plugin's
//! `screen.apply` uses. The crate queues the configuration ([`PendingConfig`]); the compositor answers it.
//!
//! ## Failure modes first
//!
//! 1. **A configuration built on an old serial.** Its `apply` or `test` is answered
//!    `cancelled` and nothing changes.
//! 2. **A head removed while the configuration is open.** The host is never asked; the
//!    configuration `failed`s.
//! 3. **Enabling one head twice in one configuration.** Protocol error `already_configured_head`.
//! 4. **A mode from another head.** Protocol error `invalid_mode`.
//! 5. **Setting one property twice on one head.** Protocol error `already_set`.
//! 6. **Reusing a configuration after `apply` or `test`.** Protocol error `already_used`.
//! 7. **A head config for a head not in the configuration.** Protocol error `unconfigured_head`
//!    on apply.
//! 8. **The engine refuses the layout.** The configuration `failed`s and the engine has put back whatever it had
//!    driven. A `test` never changes state.
//! 9. **A client that disconnects mid-configuration.** Its pending requests are dropped
//!    because its objects are no longer alive.
//! 10. **No host support.** The global is not offered.
//!
//! Heads are republished from the host's [`HeadInfo`] snapshot each time
//! [`ZwlrOutputManagementV1State::publish`] runs, which bumps the serial and retires the previous head objects with
//! `finished`.

use std::sync::{Arc, Mutex};

use smithay::reexports::wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{
        self as config_head, ZwlrOutputConfigurationHeadV1 as ZwlrOutputManagementV1ConfigurationHead,
    },
    zwlr_output_configuration_v1::{self as config, ZwlrOutputConfigurationV1 as ZwlrOutputManagementV1Configuration},
    zwlr_output_head_v1::{self as head, AdaptiveSyncState, ZwlrOutputHeadV1 as ZwlrOutputManagementV1Head},
    zwlr_output_manager_v1::{self as manager, ZwlrOutputManagerV1 as ZwlrOutputManagementV1},
    zwlr_output_mode_v1::{self as mode, ZwlrOutputModeV1 as ZwlrOutputManagementV1Mode},
};
use smithay::reexports::wayland_server::backend::{ClientId as ClientKey, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_output;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use gnoblin_types::OutputId;
use gnoblin_wayland_api::access::{Access, AccessPolicy, Global};
use gnoblin_wayland_api::host::CoreHost;
use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};
use gnoblin_wayland_types::output::{HeadInfo, HeadRequest, ModeRequest};

gnoblin_log::logger!(log = "wayland");

/// The version of `zwlr_output_manager_v1` this session serves.
pub const MANAGER_VERSION: u32 = 4;

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "zwlr-output-management-v1",
    interfaces: &[ServedInterface::new("zwlr_output_manager_v1", MANAGER_VERSION)],
    privilege: Privilege::Roster(Global::OutputManagement),
};

/// What the protocol needs of the compositor.
pub trait Host: CoreHost + Sized + 'static {
    /// The manager's bookkeeping.
    fn output_manager(&mut self) -> &mut ZwlrOutputManagementV1State;
}

/// Creates the `zwlr_output_manager_v1` global.
pub fn register<D>(registrar: &Registrar<'_>) -> GlobalId
where
    D: GlobalDispatch<ZwlrOutputManagementV1, ZwlrOutputManagementV1ManagerGlobalData> + 'static,
{
    registrar
        .display()
        .create_global::<D, ZwlrOutputManagementV1, ZwlrOutputManagementV1ManagerGlobalData>(
            MANAGER_VERSION,
            ZwlrOutputManagementV1ManagerGlobalData {
                access: Arc::clone(registrar.access()),
            },
        )
}

/// The global data of the manager: who may bind it.
pub struct ZwlrOutputManagementV1ManagerGlobalData {
    access: Arc<Access>,
}

/// The user data of a bound manager object.
pub struct ZwlrOutputManagementV1ManagerUserData;

/// The user data of a head object: the output it describes.
pub struct ZwlrOutputManagementV1HeadUserData {
    id: OutputId,
}

/// The user data of a mode object: the head it belongs to and its timing.
pub struct ZwlrOutputManagementV1ModeUserData {
    head: OutputId,
    mode: ModeRequest,
}

/// The shared state of one configuration and its configuration-head objects.
#[derive(Default)]
struct ConfigInner {
    /// The serial the client built the configuration on.
    serial: u32,
    /// Whether `apply` or `test` has been sent, after which the object is spent.
    used: bool,
    /// One entry per head the configuration names, in the order the client named them.
    heads: Vec<(OutputId, HeadRequest)>,
}

/// The user data of a configuration object.
pub struct ZwlrOutputManagementV1ConfigUserData {
    inner: Arc<Mutex<ConfigInner>>,
}

/// The user data of a configuration-head object: its slot in the configuration.
pub struct ZwlrOutputManagementV1ConfigHeadUserData {
    inner: Arc<Mutex<ConfigInner>>,
    index: usize,
}

/// A configuration the client asked to apply or test, waiting for the host.
pub struct PendingConfig {
    /// The configuration object that receives `succeeded`, `failed` or `cancelled`.
    pub object: ZwlrOutputManagementV1Configuration,
    pub serial: u32,
    pub requests: Vec<HeadRequest>,
    pub test_only: bool,
}

/// The output manager's bookkeeping inside the compositor state.
pub struct ZwlrOutputManagementV1State {
    /// Creates the head and mode objects each announcement sends.
    display: DisplayHandle,
    /// The configuration serial; bumped by every change a client can observe.
    serial: u32,
    /// The heads as the host last reported them.
    heads: Vec<HeadInfo>,
    /// Every bound manager, so a change can be announced to each.
    managers: Vec<ZwlrOutputManagementV1>,
    /// The head objects each manager was told about, retired on the next change.
    head_objects: Vec<(ZwlrOutputManagementV1, Vec<ZwlrOutputManagementV1Head>)>,
    /// Configurations waiting for the host.
    pending: Vec<PendingConfig>,
}

impl ZwlrOutputManagementV1State {
    pub fn new(display: DisplayHandle) -> Self {
        Self {
            display,
            serial: 0,
            heads: Vec::new(),
            managers: Vec::new(),
            head_objects: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// Takes the configurations waiting for the host, leaving none behind.
    pub fn take_pending(&mut self) -> Vec<PendingConfig> {
        std::mem::take(&mut self.pending)
    }

    /// The configuration serial: the one a configuration must have been built on to be answered.
    #[must_use]
    pub const fn serial(&self) -> u32 {
        self.serial
    }

    /// The heads as the host last reported them.
    #[must_use]
    pub fn heads(&self) -> &[HeadInfo] {
        &self.heads
    }

    /// Replaces the advertised heads with the host's snapshot and announces the change.
    ///
    /// Every bound manager retires its old head objects with `finished`, receives the new
    /// ones, and is sent `done` with a new serial. A client holding a configuration on the
    /// old serial is cancelled the next time it applies or tests.
    pub fn publish<D>(&mut self, heads: Vec<HeadInfo>)
    where
        D: Dispatch<ZwlrOutputManagementV1Head, ZwlrOutputManagementV1HeadUserData>
            + Dispatch<ZwlrOutputManagementV1Mode, ZwlrOutputManagementV1ModeUserData>
            + 'static,
    {
        self.heads = heads;
        self.serial = self.serial.wrapping_add(1);
        let serial = self.serial;
        let managers = self.managers.clone();
        for bound in &managers {
            announce::<D>(bound, &mut self.head_objects, &self.heads, serial, &self.display);
        }
    }
}

/// Sends a manager its heads and `done` for `serial`, retiring the head objects it had.
fn announce<D>(
    manager: &ZwlrOutputManagementV1,
    head_objects: &mut Vec<(ZwlrOutputManagementV1, Vec<ZwlrOutputManagementV1Head>)>,
    heads: &[HeadInfo],
    serial: u32,
    display: &DisplayHandle,
) where
    D: Dispatch<ZwlrOutputManagementV1Head, ZwlrOutputManagementV1HeadUserData>
        + Dispatch<ZwlrOutputManagementV1Mode, ZwlrOutputManagementV1ModeUserData>
        + 'static,
{
    let slot = head_objects.iter().position(|(bound, _)| bound == manager);
    if let Some(index) = slot {
        for old in head_objects[index].1.drain(..) {
            old.finished();
        }
    } else {
        head_objects.push((manager.clone(), Vec::new()));
    }
    let Some(client) = manager.client() else {
        return;
    };
    let Some((_, objects)) = head_objects.iter_mut().find(|(bound, _)| bound == manager) else {
        return;
    };
    for info in heads {
        let Ok(head_object) = client
            .create_resource::<ZwlrOutputManagementV1Head, ZwlrOutputManagementV1HeadUserData, D>(
                display,
                manager.version(),
                ZwlrOutputManagementV1HeadUserData { id: info.id },
            )
        else {
            continue;
        };
        manager.head(&head_object);
        head_object.name(info.name.clone());
        head_object.description(info.description.clone());
        head_object.physical_size(info.physical_mm.0, info.physical_mm.1);
        for (index, mode_info) in info.modes.iter().enumerate() {
            let Ok(mode_object) = client
                .create_resource::<ZwlrOutputManagementV1Mode, ZwlrOutputManagementV1ModeUserData, D>(
                    display,
                    head_object.version(),
                    ZwlrOutputManagementV1ModeUserData {
                        head: info.id,
                        mode: ModeRequest {
                            width: mode_info.width,
                            height: mode_info.height,
                            refresh_mhz: mode_info.refresh_mhz,
                        },
                    },
                )
            else {
                continue;
            };
            head_object.mode(&mode_object);
            mode_object.size(mode_info.width, mode_info.height);
            mode_object.refresh(mode_info.refresh_mhz);
            if mode_info.preferred {
                mode_object.preferred();
            }
            if info.current == Some(index) {
                head_object.current_mode(&mode_object);
            }
        }
        head_object.enabled(i32::from(info.enabled));
        head_object.position(info.position.0, info.position.1);
        head_object
            .transform(wl_output::Transform::try_from(info.transform as u32).unwrap_or(wl_output::Transform::Normal));
        head_object.scale(info.scale);
        head_object.make(info.make.clone());
        head_object.model(info.model.clone());
        head_object.serial_number(info.serial.clone());
        head_object.adaptive_sync(if info.adaptive_sync {
            AdaptiveSyncState::Enabled
        } else {
            AdaptiveSyncState::Disabled
        });
        objects.push(head_object);
    }
    manager.done(serial);
}

impl<D> GlobalDispatch2<ZwlrOutputManagementV1, D> for ZwlrOutputManagementV1ManagerGlobalData
where
    D: Host
        + Dispatch<ZwlrOutputManagementV1, ZwlrOutputManagementV1ManagerUserData>
        + Dispatch<ZwlrOutputManagementV1Head, ZwlrOutputManagementV1HeadUserData>
        + Dispatch<ZwlrOutputManagementV1Mode, ZwlrOutputManagementV1ModeUserData>,
{
    fn bind(
        &self,
        state: &mut D,
        _dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagementV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        let manager = data_init.init(resource, ZwlrOutputManagementV1ManagerUserData);
        let manager_state = state.output_manager();
        manager_state.managers.push(manager.clone());
        let serial = manager_state.serial;
        let heads = manager_state.heads.clone();
        announce::<D>(
            &manager,
            &mut manager_state.head_objects,
            &heads,
            serial,
            &manager_state.display,
        );
        log::debug!(area = "output-manager", client = ?client.id(), "a client bound the output manager");
    }

    fn can_view(&self, client: &Client) -> bool {
        AccessPolicy::allows(&*self.access, &client.id(), Global::OutputManagement)
    }
}

impl<D> Dispatch2<ZwlrOutputManagementV1, D> for ZwlrOutputManagementV1ManagerUserData
where
    D: Host + Dispatch<ZwlrOutputManagementV1Configuration, ZwlrOutputManagementV1ConfigUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        manager: &ZwlrOutputManagementV1,
        request: manager::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            manager::Request::CreateConfiguration { id, serial } => {
                let inner = Arc::new(Mutex::new(ConfigInner {
                    serial,
                    ..ConfigInner::default()
                }));
                data_init.init(id, ZwlrOutputManagementV1ConfigUserData { inner });
            }
            manager::Request::Stop => {
                manager.finished();
                state.output_manager().managers.retain(|bound| bound != manager);
            }
            _ => log::trace!(area = "output-manager", "an unknown manager request"),
        }
    }

    fn destroyed(&self, state: &mut D, _client: ClientKey, manager: &ZwlrOutputManagementV1) {
        state.output_manager().managers.retain(|bound| bound != manager);
        state
            .output_manager()
            .head_objects
            .retain(|(bound, _)| bound != manager);
    }
}

impl<D> Dispatch2<ZwlrOutputManagementV1Head, D> for ZwlrOutputManagementV1HeadUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _head: &ZwlrOutputManagementV1Head,
        request: head::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            head::Request::Release => {}
            _ => log::trace!(area = "output-manager", "an unknown head request"),
        }
    }
}

impl<D> Dispatch2<ZwlrOutputManagementV1Mode, D> for ZwlrOutputManagementV1ModeUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _mode: &ZwlrOutputManagementV1Mode,
        request: mode::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            mode::Request::Release => {}
            _ => log::trace!(area = "output-manager", "an unknown mode request"),
        }
    }
}

impl<D> Dispatch2<ZwlrOutputManagementV1Configuration, D> for ZwlrOutputManagementV1ConfigUserData
where
    D: Host + Dispatch<ZwlrOutputManagementV1ConfigurationHead, ZwlrOutputManagementV1ConfigHeadUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        object: &ZwlrOutputManagementV1Configuration,
        request: config::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            config::Request::EnableHead { id, head } => {
                let Some(id_of) = head_id(&head) else {
                    return;
                };
                let mut inner = self.inner.lock().expect("configuration lock");
                if inner.used {
                    object.post_error(
                        config::Error::AlreadyUsed,
                        "the configuration was already applied or tested",
                    );
                    return;
                }
                if inner.heads.iter().any(|(existing, _)| *existing == id_of) {
                    object.post_error(
                        config::Error::AlreadyConfiguredHead,
                        "the head is already part of this configuration",
                    );
                    return;
                }
                let index = inner.heads.len();
                inner.heads.push((
                    id_of,
                    HeadRequest {
                        head: id_of,
                        enabled: true,
                        mode: None,
                        position: None,
                        transform: None,
                        scale: None,
                        adaptive_sync: None,
                    },
                ));
                data_init.init(
                    id,
                    ZwlrOutputManagementV1ConfigHeadUserData {
                        inner: Arc::clone(&self.inner),
                        index,
                    },
                );
            }
            config::Request::DisableHead { head } => {
                let Some(id_of) = head_id(&head) else {
                    return;
                };
                let mut inner = self.inner.lock().expect("configuration lock");
                if inner.used {
                    object.post_error(
                        config::Error::AlreadyUsed,
                        "the configuration was already applied or tested",
                    );
                    return;
                }
                if inner.heads.iter().any(|(existing, _)| *existing == id_of) {
                    object.post_error(
                        config::Error::AlreadyConfiguredHead,
                        "the head is already part of this configuration",
                    );
                    return;
                }
                inner.heads.push((
                    id_of,
                    HeadRequest {
                        head: id_of,
                        enabled: false,
                        mode: None,
                        position: None,
                        transform: None,
                        scale: None,
                        adaptive_sync: None,
                    },
                ));
            }
            config::Request::Apply => queue(state, object, &self.inner, false),
            config::Request::Test => queue(state, object, &self.inner, true),
            config::Request::Destroy => {}
            _ => log::trace!(area = "output-manager", "an unknown configuration request"),
        }
    }
}

/// Marks the configuration spent and queues it for the host, or cancels it at once when its
/// serial is stale.
fn queue<D: Host>(
    state: &mut D,
    object: &ZwlrOutputManagementV1Configuration,
    inner: &Arc<Mutex<ConfigInner>>,
    test_only: bool,
) {
    let mut guard = inner.lock().expect("configuration lock");
    if guard.used {
        object.post_error(
            config::Error::AlreadyUsed,
            "the configuration was already applied or tested",
        );
        return;
    }
    guard.used = true;
    let requests: Vec<HeadRequest> = guard.heads.iter().map(|(_, request)| request.clone()).collect();
    let serial = guard.serial;
    drop(guard);
    if serial != state.output_manager().serial {
        object.cancelled();
        return;
    }
    state.output_manager().pending.push(PendingConfig {
        object: object.clone(),
        serial,
        requests,
        test_only,
    });
}

/// The output a head object describes, or [`None`] for a head the compositor did not create.
fn head_id(head: &ZwlrOutputManagementV1Head) -> Option<OutputId> {
    head.data::<ZwlrOutputManagementV1HeadUserData>().map(|data| data.id)
}

impl<D> Dispatch2<ZwlrOutputManagementV1ConfigurationHead, D> for ZwlrOutputManagementV1ConfigHeadUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        object: &ZwlrOutputManagementV1ConfigurationHead,
        request: config_head::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        let mut inner = self.inner.lock().expect("configuration lock");
        if inner.used {
            object.post_error(
                config::Error::AlreadyUsed as u32,
                "the configuration was already applied or tested",
            );
            return;
        }
        let entry = &mut inner.heads[self.index].1;
        match request {
            config_head::Request::SetMode { mode } => {
                if entry.mode.is_some() {
                    object.post_error(config_head::Error::AlreadySet, "the mode was already set");
                    return;
                }
                let Some(mode_data) = mode.data::<ZwlrOutputManagementV1ModeUserData>() else {
                    return;
                };
                if mode_data.head != entry.head {
                    object.post_error(config_head::Error::InvalidMode, "the mode belongs to another head");
                    return;
                }
                entry.mode = Some(mode_data.mode);
            }
            config_head::Request::SetCustomMode { width, height, refresh } => {
                if entry.mode.is_some() {
                    object.post_error(config_head::Error::AlreadySet, "the mode was already set");
                    return;
                }
                entry.mode = Some(ModeRequest {
                    width,
                    height,
                    refresh_mhz: refresh,
                });
            }
            config_head::Request::SetPosition { x, y } => {
                if entry.position.is_some() {
                    object.post_error(config_head::Error::AlreadySet, "the position was already set");
                    return;
                }
                entry.position = Some((x, y));
            }
            config_head::Request::SetTransform { transform } => {
                if entry.transform.is_some() {
                    object.post_error(config_head::Error::AlreadySet, "the transform was already set");
                    return;
                }
                match transform {
                    WEnum::Value(value) => entry.transform = Some(value as i32),
                    WEnum::Unknown(_) => {
                        object.post_error(
                            config_head::Error::InvalidTransform,
                            "the transform is outside the enum",
                        );
                    }
                }
            }
            config_head::Request::SetScale { scale } => {
                if entry.scale.is_some() {
                    object.post_error(config_head::Error::AlreadySet, "the scale was already set");
                    return;
                }
                if scale <= 0.0 {
                    object.post_error(config_head::Error::InvalidScale, "the scale is not positive");
                    return;
                }
                entry.scale = Some(scale);
            }
            config_head::Request::SetAdaptiveSync { state } => {
                if entry.adaptive_sync.is_some() {
                    object.post_error(config_head::Error::AlreadySet, "adaptive sync was already set");
                    return;
                }
                match state {
                    WEnum::Value(AdaptiveSyncState::Enabled) => entry.adaptive_sync = Some(true),
                    WEnum::Value(AdaptiveSyncState::Disabled) => entry.adaptive_sync = Some(false),
                    _ => object.post_error(
                        config_head::Error::InvalidAdaptiveSyncState,
                        "the adaptive sync state is neither disabled nor enabled",
                    ),
                }
            }
            _ => log::trace!(area = "output-manager", "an unknown configuration-head request"),
        }
    }
}
