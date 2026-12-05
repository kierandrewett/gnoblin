//! XML protocol `color_management_v1` (`<protocol name="color_management_v1">`); interfaces served:
//! `wp_color_manager_v1`.
//!
//! `wp_color_management_v1`: a client says what its pixels mean (an image description: a transfer function, primaries
//! and luminances), and asks what an output and its surface's outputs expect.
//!
//! Version 1 is served. What is advertised:
//!
//! - render intent `perceptual` only: the compositor maps every description perceptually (BT.2390 when the content is
//!   brighter than the output), so the others are not offered;
//! - features `parametric`, `set_primaries`, `set_luminances` and `set_mastering_display_primaries`; no ICC profiles
//!   (`icc_v2_v4`, which needs an ICC engine), no `set_tf_power`, no `windows_scrgb`, no `extended_target_volume`;
//! - transfer functions [`TRANSFER_FUNCTIONS`] (sRGB, extended sRGB, gamma 2.2, BT.1886, extended linear, PQ, HLG) and
//!   primaries [`PRIMARIES`] (sRGB, BT.2020, Display P3, DCI-P3, Adobe RGB).
//!
//! A surface's description is double-buffered in its cached state ([`committed`]), read by the compositor's surface
//! tree into the layer it draws. An output's description and a surface's preferred one come from the [`Host`]; the
//! compositor calls [`ColorManagementExt::refresh_color_descriptions`] after outputs change, which sends
//! `image_description_changed` and `preferred_changed` where the answer moved.
//!
//! # Failure modes
//!
//! 1. **Two objects for one surface.** `surface_exists` is posted on the manager; the first object keeps the surface.
//! 2. **A feature that was not advertised.** `create_icc_creator`, `create_windows_scrgb` and `set_tf_power` post
//!    `unsupported_feature`.
//! 3. **An incomplete or contradictory parameter set.** `create` without a transfer function or primaries posts
//!    `incomplete_set`; a second `set_*` of one property posts `already_set`; an unadvertised name posts `invalid_tf` or
//!    `invalid_primaries_named`; a maximum or reference at or below the minimum, or (version 1) a max_cll or max_fall
//!    outside the mastering range or max_fall above max_cll, posts `invalid_luminance`.
//! 4. **A description that is not ready set on a surface, or an intent not advertised.** `image_description` and
//!    `render_intent` are posted on the surface object.
//! 5. **A request on an object whose surface is gone.** `inert` is posted; an output object whose output is gone answers
//!    `failed` with `no_output`.
//! 6. **`get_information` on a client's own description.** `no_information` is posted: only the compositor's
//!    descriptions (an output's, a preferred one) carry information.
//!
//! Each has a test in this crate's `tests/color_management.rs`, except the description that is not ready in 4: the only
//! one a client can hold is an output's description that failed because the output went away between the two requests,
//! which a test cannot time.

use std::sync::Mutex;

use smithay::reexports::wayland_protocols::wp::color_management::v1::server::{
    wp_color_management_output_v1::{self, WpColorManagementOutputV1},
    wp_color_management_surface_feedback_v1::{self, WpColorManagementSurfaceFeedbackV1},
    wp_color_management_surface_v1::{self, WpColorManagementSurfaceV1},
    wp_color_manager_v1::{self, Feature, RenderIntent, WpColorManagerV1},
    wp_image_description_creator_params_v1::{self, WpImageDescriptionCreatorParamsV1},
    wp_image_description_info_v1::WpImageDescriptionInfoV1,
    wp_image_description_v1::{self, Cause, WpImageDescriptionV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::{Cacheable, SurfaceData, with_states};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};

pub use smithay::reexports::wayland_protocols::wp::color_management::v1::server::wp_color_manager_v1::{
    Primaries as NamedPrimaries, TransferFunction as NamedTransferFunction,
};

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "wp-color-management-v1",
    interfaces: &[ServedInterface::new("wp_color_manager_v1", VERSION)],
    privilege: Privilege::Core,
};

/// The version of `wp_color_manager_v1` this compositor serves.
const VERSION: u32 = 1;

/// The features advertised.
const FEATURES: [Feature; 4] = [
    Feature::Parametric,
    Feature::SetPrimaries,
    Feature::SetLuminances,
    Feature::SetMasteringDisplayPrimaries,
];

/// The transfer functions a client may name.
pub const TRANSFER_FUNCTIONS: [NamedTransferFunction; 7] = [
    NamedTransferFunction::Srgb,
    NamedTransferFunction::ExtSrgb,
    NamedTransferFunction::Gamma22,
    NamedTransferFunction::Bt1886,
    NamedTransferFunction::ExtLinear,
    NamedTransferFunction::St2084Pq,
    NamedTransferFunction::Hlg,
];

/// The primaries a client may name.
pub const PRIMARIES: [NamedPrimaries; 5] = [
    NamedPrimaries::Srgb,
    NamedPrimaries::Bt2020,
    NamedPrimaries::DisplayP3,
    NamedPrimaries::DciP3,
    NamedPrimaries::AdobeRgb,
];

/// CIE 1931 xy chromaticities of three primaries and a white point, each coordinate times one million (the wire's
/// units).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chromaticities {
    /// Red x, y.
    pub red: (i32, i32),
    /// Green x, y.
    pub green: (i32, i32),
    /// Blue x, y.
    pub blue: (i32, i32),
    /// White point x, y.
    pub white: (i32, i32),
}

impl Chromaticities {
    /// The chromaticities a name stands for.
    #[must_use]
    pub const fn of(named: NamedPrimaries) -> Option<Self> {
        const D65: (i32, i32) = (312_700, 329_000);
        Some(match named {
            NamedPrimaries::Srgb => Self {
                red: (640_000, 330_000),
                green: (300_000, 600_000),
                blue: (150_000, 60_000),
                white: D65,
            },
            NamedPrimaries::Bt2020 => Self {
                red: (708_000, 292_000),
                green: (170_000, 797_000),
                blue: (131_000, 46_000),
                white: D65,
            },
            NamedPrimaries::DisplayP3 => Self {
                red: (680_000, 320_000),
                green: (265_000, 690_000),
                blue: (150_000, 60_000),
                white: D65,
            },
            NamedPrimaries::DciP3 => Self {
                red: (680_000, 320_000),
                green: (265_000, 690_000),
                blue: (150_000, 60_000),
                white: (314_000, 351_000),
            },
            NamedPrimaries::AdobeRgb => Self {
                red: (640_000, 330_000),
                green: (210_000, 710_000),
                blue: (150_000, 60_000),
                white: D65,
            },
            _ => return None,
        })
    }
}

/// A luminance range and reference white in the wire's units: `min` in 1/10000 cd/m², the others in cd/m².
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Luminances {
    /// The minimum, cd/m² times 10000.
    pub min: u32,
    /// The maximum, cd/m².
    pub max: u32,
    /// Reference white, cd/m².
    pub reference: u32,
}

impl Luminances {
    /// The protocol's default for a transfer function: PQ 0.005..10000 with 203, HLG 0.005..1000 with 203, and the
    /// sRGB viewing conditions (0.2..80 with 80) for the rest.
    #[must_use]
    pub fn default_for(transfer: NamedTransferFunction) -> Self {
        match transfer {
            NamedTransferFunction::St2084Pq => Self {
                min: 50,
                max: 10_000,
                reference: 203,
            },
            NamedTransferFunction::Hlg => Self {
                min: 50,
                max: 1_000,
                reference: 203,
            },
            _ => Self {
                min: 2_000,
                max: 80,
                reference: 80,
            },
        }
    }
}

/// An image description, as a client builds it or the compositor states it, in the wire's units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Description {
    /// The transfer function.
    pub transfer: NamedTransferFunction,
    /// The primary colour volume's primaries and white point.
    pub primaries: Chromaticities,
    /// The name the primaries were given by, when they were named.
    pub primaries_named: Option<NamedPrimaries>,
    /// The primary colour volume's luminances (the defaults of the transfer function when the client set none).
    pub luminances: Luminances,
    /// The mastering display's primaries, when set (the target colour volume).
    pub mastering_primaries: Option<Chromaticities>,
    /// The mastering display's minimum (cd/m² times 10000) and maximum (cd/m²), when set.
    pub mastering_luminance: Option<(u32, u32)>,
    /// The maximum content light level, cd/m², when set.
    pub max_cll: Option<u32>,
    /// The maximum frame-average light level, cd/m², when set.
    pub max_fall: Option<u32>,
}

impl Description {
    /// A description made of a named transfer function and named primaries with default luminances.
    #[must_use]
    pub fn named(transfer: NamedTransferFunction, primaries: NamedPrimaries) -> Self {
        Self {
            transfer,
            primaries: Chromaticities::of(primaries).unwrap_or(SRGB_CHROMATICITIES),
            primaries_named: Some(primaries),
            luminances: Luminances::default_for(transfer),
            mastering_primaries: None,
            mastering_luminance: None,
            max_cll: None,
            max_fall: None,
        }
    }

    /// The mastering range, or the primary volume's when none was set (PQ's maximum is its minimum plus 10000).
    fn target_luminance(&self) -> (u32, u32) {
        self.mastering_luminance.unwrap_or_else(|| {
            let max = if self.transfer == NamedTransferFunction::St2084Pq {
                self.luminances.min / 10_000 + 10_000
            } else {
                self.luminances.max
            };
            (self.luminances.min, max)
        })
    }
}

const SRGB_CHROMATICITIES: Chromaticities = Chromaticities {
    red: (640_000, 330_000),
    green: (300_000, 600_000),
    blue: (150_000, 60_000),
    white: (312_700, 329_000),
};

/// What the protocol needs of the compositor.
pub trait Host: Sized + 'static {
    /// The description `output` composes in and its scan-out expects, or `None` when the compositor no longer shows
    /// the output.
    fn output_description(&self, output: &WlOutput) -> Option<Description>;

    /// The description the compositor prefers for `surface`: its main output's.
    fn preferred_description(&self, surface: &WlSurface) -> Description;

    /// The protocol's own records.
    fn color_management(&mut self) -> &mut ColorManagement;
}

/// The objects that are told when an answer changes, and the identity numbers of the descriptions handed out.
#[derive(Debug, Default)]
pub struct ColorManagement {
    outputs: Vec<OutputObject>,
    feedbacks: Vec<FeedbackObject>,
    identities: Vec<(Description, u32)>,
    informing: Vec<(WpImageDescriptionInfoV1, Description)>,
}

#[derive(Debug)]
struct OutputObject {
    object: WpColorManagementOutputV1,
    output: Weak<WlOutput>,
    told: Option<Description>,
}

#[derive(Debug)]
struct FeedbackObject {
    object: WpColorManagementSurfaceFeedbackV1,
    surface: Weak<WlSurface>,
    told: Description,
}

impl ColorManagement {
    /// The identity of `description`: the same number for equal descriptions, a new one for a new description.
    fn identity(&mut self, description: Description) -> u32 {
        if let Some((_, identity)) = self.identities.iter().find(|(known, _)| *known == description) {
            return *identity;
        }
        let identity = u32::try_from(self.identities.len()).map_or(u32::MAX, |count| count.saturating_add(1));
        self.identities.push((description, identity));
        identity
    }
}

/// Tells clients what changed.
pub trait ColorManagementExt: Host {
    /// Sends `image_description_changed` to each output object whose output's description is no longer what it was
    /// told, and `preferred_changed` to each feedback object whose surface's preferred description moved. Called after
    /// an output's configuration or a surface's outputs changed; for an output, before its `wl_output.done`.
    fn refresh_color_descriptions(&mut self) {
        let mut outputs = std::mem::take(&mut self.color_management().outputs);
        outputs.retain(|record| record.object.is_alive());
        for record in &mut outputs {
            let Ok(output) = record.output.upgrade() else { continue };
            let now = self.output_description(&output);
            if now != record.told {
                record.told = now;
                record.object.image_description_changed();
            }
        }
        self.color_management().outputs = outputs;
        let mut feedbacks = std::mem::take(&mut self.color_management().feedbacks);
        feedbacks.retain(|record| record.object.is_alive());
        for record in &mut feedbacks {
            let Ok(surface) = record.surface.upgrade() else {
                continue;
            };
            let now = self.preferred_description(&surface);
            if now != record.told {
                record.told = now;
                let identity = self.color_management().identity(now);
                record.object.preferred_changed(identity);
            }
        }
        self.color_management().feedbacks = feedbacks;
    }

    /// Sends the information asked for since the last call. `done` destroys a `wp_image_description_info_v1`, and an
    /// object destroyed inside the request that created it never gets its data, so `get_information` only queues the
    /// object and the compositor calls this after each dispatch of client requests.
    fn send_color_information(&mut self) {
        for (info, description) in std::mem::take(&mut self.color_management().informing) {
            if info.is_alive() {
                inform(&info, &description);
            }
        }
    }
}

impl<T: Host> ColorManagementExt for T {}

/// The double-buffered state, kept in the surface's cached state.
#[derive(Clone, Copy, Debug, Default)]
struct Cached(Option<Description>);

impl Cacheable for Cached {
    fn commit(&mut self, _handle: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _handle: &DisplayHandle) {
        *into = self;
    }
}

/// Whether the surface has a `wp_color_management_surface_v1`.
#[derive(Debug, Default)]
struct SurfaceRecord {
    taken: bool,
}

/// User data of a `wp_color_manager_v1`.
#[derive(Debug)]
pub struct ManagerUserData;

/// User data of a `wp_color_management_output_v1`.
#[derive(Debug)]
pub struct OutputUserData {
    output: Weak<WlOutput>,
}

/// User data of a `wp_color_management_surface_v1`.
#[derive(Debug)]
pub struct SurfaceUserData {
    surface: Weak<WlSurface>,
}

/// User data of a `wp_color_management_surface_feedback_v1`.
#[derive(Debug)]
pub struct FeedbackUserData {
    surface: Weak<WlSurface>,
}

/// User data of a `wp_image_description_creator_params_v1`: the properties set so far.
#[derive(Debug, Default)]
pub struct CreatorUserData(Mutex<Params>);

#[derive(Clone, Copy, Debug, Default)]
struct Params {
    transfer: Option<NamedTransferFunction>,
    primaries: Option<(Chromaticities, Option<NamedPrimaries>)>,
    luminances: Option<Luminances>,
    mastering_primaries: Option<Chromaticities>,
    mastering_luminance: Option<(u32, u32)>,
    max_cll: Option<u32>,
    max_fall: Option<u32>,
}

/// User data of a `wp_image_description_v1`: the description it holds (`None` for one that failed) and whether
/// `get_information` is allowed on it.
#[derive(Debug)]
pub struct ImageDescriptionUserData {
    description: Option<Description>,
    informative: bool,
}

/// User data of a `wp_image_description_info_v1`.
#[derive(Debug)]
pub struct InfoUserData;

/// Creates the `wp_color_manager_v1` global.
pub fn register<D>(registrar: &Registrar<'_>) -> GlobalId
where
    D: GlobalDispatch<WpColorManagerV1, ManagerUserData> + 'static,
{
    registrar
        .display()
        .create_global::<D, WpColorManagerV1, _>(VERSION, ManagerUserData)
}

/// What `surface` last committed: `None` when it has no description (drawn as sRGB).
#[must_use]
pub fn committed(surface: &WlSurface) -> Option<Description> {
    with_states(surface, |states| states.cached_state.get::<Cached>().current().0)
}

impl<D> GlobalDispatch2<WpColorManagerV1, D> for ManagerUserData
where
    D: Dispatch<WpColorManagerV1, ManagerUserData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<WpColorManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        let manager = data_init.init(resource, ManagerUserData);
        manager.supported_intent(RenderIntent::Perceptual);
        for feature in FEATURES {
            manager.supported_feature(feature);
        }
        for transfer in TRANSFER_FUNCTIONS {
            manager.supported_tf_named(transfer);
        }
        for primaries in PRIMARIES {
            manager.supported_primaries_named(primaries);
        }
        manager.done();
    }
}

impl<D> Dispatch2<WpColorManagerV1, D> for ManagerUserData
where
    D: Host
        + Dispatch<WpColorManagementOutputV1, OutputUserData>
        + Dispatch<WpColorManagementSurfaceV1, SurfaceUserData>
        + Dispatch<WpColorManagementSurfaceFeedbackV1, FeedbackUserData>
        + Dispatch<WpImageDescriptionCreatorParamsV1, CreatorUserData>
        + Dispatch<WpImageDescriptionV1, ImageDescriptionUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        resource: &WpColorManagerV1,
        request: wp_color_manager_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_color_manager_v1::Request::GetOutput { id, output } => {
                let object = data_init.init(
                    id,
                    OutputUserData {
                        output: output.downgrade(),
                    },
                );
                let told = state.output_description(&output);
                state.color_management().outputs.push(OutputObject {
                    object,
                    output: output.downgrade(),
                    told,
                });
            }
            wp_color_manager_v1::Request::GetSurface { id, surface } => {
                let taken = with_states(&surface, |states| {
                    record(states)
                        .lock()
                        .is_ok_and(|mut record| std::mem::replace(&mut record.taken, true))
                });
                if taken {
                    resource.post_error(
                        wp_color_manager_v1::Error::SurfaceExists,
                        "the surface already has a wp_color_management_surface_v1",
                    );
                    return;
                }
                data_init.init(
                    id,
                    SurfaceUserData {
                        surface: surface.downgrade(),
                    },
                );
            }
            wp_color_manager_v1::Request::GetSurfaceFeedback { id, surface } => {
                let object = data_init.init(
                    id,
                    FeedbackUserData {
                        surface: surface.downgrade(),
                    },
                );
                let told = state.preferred_description(&surface);
                state.color_management().feedbacks.push(FeedbackObject {
                    object,
                    surface: surface.downgrade(),
                    told,
                });
            }
            wp_color_manager_v1::Request::CreateParametricCreator { obj } => {
                data_init.init(obj, CreatorUserData::default());
            }
            wp_color_manager_v1::Request::CreateIccCreator { .. } => resource.post_error(
                wp_color_manager_v1::Error::UnsupportedFeature,
                "ICC profiles are not supported (icc_v2_v4 is not advertised)",
            ),
            wp_color_manager_v1::Request::CreateWindowsScrgb { .. } => resource.post_error(
                wp_color_manager_v1::Error::UnsupportedFeature,
                "windows_scrgb is not advertised",
            ),
            wp_color_manager_v1::Request::Destroy => {}
            _ => resource.post_error(
                wp_color_manager_v1::Error::UnsupportedFeature,
                "the request is not part of version 1",
            ),
        }
    }
}

/// Makes a `wp_image_description_v1` the compositor states, sends `ready` with its identity, and allows
/// `get_information` on it.
fn stated<D>(state: &mut D, id: New<WpImageDescriptionV1>, description: Description, data_init: &mut DataInit<'_, D>)
where
    D: Host + Dispatch<WpImageDescriptionV1, ImageDescriptionUserData>,
{
    let object = data_init.init(
        id,
        ImageDescriptionUserData {
            description: Some(description),
            informative: true,
        },
    );
    object.ready(state.color_management().identity(description));
}

impl<D> Dispatch2<WpColorManagementOutputV1, D> for OutputUserData
where
    D: Host + Dispatch<WpImageDescriptionV1, ImageDescriptionUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _resource: &WpColorManagementOutputV1,
        request: wp_color_management_output_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_color_management_output_v1::Request::GetImageDescription { image_description } => {
                let description = self
                    .output
                    .upgrade()
                    .ok()
                    .and_then(|output| state.output_description(&output));
                match description {
                    Some(description) => stated(state, image_description, description, data_init),
                    None => {
                        let object = data_init.init(
                            image_description,
                            ImageDescriptionUserData {
                                description: None,
                                informative: false,
                            },
                        );
                        object.failed(Cause::NoOutput, "the output is gone".to_owned());
                    }
                }
            }
            wp_color_management_output_v1::Request::Destroy => {}
            _ => unreachable!("wp_color_management_output_v1 has two requests"),
        }
    }
}

impl<D> Dispatch2<WpColorManagementSurfaceV1, D> for SurfaceUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        resource: &WpColorManagementSurfaceV1,
        request: wp_color_management_surface_v1::Request,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        let Ok(surface) = self.surface.upgrade() else {
            if !matches!(request, wp_color_management_surface_v1::Request::Destroy) {
                resource.post_error(
                    wp_color_management_surface_v1::Error::Inert,
                    "the surface of this wp_color_management_surface_v1 is gone",
                );
            }
            return;
        };
        match request {
            wp_color_management_surface_v1::Request::SetImageDescription {
                image_description,
                render_intent,
            } => {
                let Some(description) = image_description
                    .data::<ImageDescriptionUserData>()
                    .and_then(|data| data.description)
                else {
                    resource.post_error(
                        wp_color_management_surface_v1::Error::ImageDescription,
                        "the image description is not ready",
                    );
                    return;
                };
                if render_intent != WEnum::Value(RenderIntent::Perceptual) {
                    resource.post_error(
                        wp_color_management_surface_v1::Error::RenderIntent,
                        "only the perceptual render intent is advertised",
                    );
                    return;
                }
                pending(&surface, Some(description));
            }
            wp_color_management_surface_v1::Request::UnsetImageDescription => pending(&surface, None),
            wp_color_management_surface_v1::Request::Destroy => release(&surface),
            _ => unreachable!("wp_color_management_surface_v1 has three requests"),
        }
    }

    fn destroyed(&self, _state: &mut D, _client: ClientId, _resource: &WpColorManagementSurfaceV1) {
        if let Ok(surface) = self.surface.upgrade() {
            release(&surface);
        }
    }
}

impl<D> Dispatch2<WpColorManagementSurfaceFeedbackV1, D> for FeedbackUserData
where
    D: Host + Dispatch<WpImageDescriptionV1, ImageDescriptionUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        resource: &WpColorManagementSurfaceFeedbackV1,
        request: wp_color_management_surface_feedback_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        let image_description = match request {
            wp_color_management_surface_feedback_v1::Request::GetPreferred { image_description }
            | wp_color_management_surface_feedback_v1::Request::GetPreferredParametric { image_description } => {
                image_description
            }
            wp_color_management_surface_feedback_v1::Request::Destroy => return,
            _ => unreachable!("wp_color_management_surface_feedback_v1 has three requests"),
        };
        let Ok(surface) = self.surface.upgrade() else {
            resource.post_error(
                wp_color_management_surface_feedback_v1::Error::Inert,
                "the surface of this wp_color_management_surface_feedback_v1 is gone",
            );
            return;
        };
        let description = state.preferred_description(&surface);
        stated(state, image_description, description, data_init);
    }
}

impl<D> Dispatch2<WpImageDescriptionCreatorParamsV1, D> for CreatorUserData
where
    D: Host + Dispatch<WpImageDescriptionV1, ImageDescriptionUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        resource: &WpImageDescriptionCreatorParamsV1,
        request: wp_image_description_creator_params_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        use wp_image_description_creator_params_v1::{Error, Request};
        let Ok(mut params) = self.0.lock() else { return };
        let refuse = |error: Error, message: &str| resource.post_error(error, message.to_owned());
        match request {
            Request::Create { image_description } => {
                let (Some(transfer), Some((primaries, primaries_named))) = (params.transfer, params.primaries) else {
                    refuse(Error::IncompleteSet, "create needs a transfer function and primaries");
                    return;
                };
                let description = Description {
                    transfer,
                    primaries,
                    primaries_named,
                    luminances: params.luminances.unwrap_or_else(|| Luminances::default_for(transfer)),
                    mastering_primaries: params.mastering_primaries,
                    mastering_luminance: params.mastering_luminance,
                    max_cll: params.max_cll,
                    max_fall: params.max_fall,
                };
                if let Err(message) = light_levels_fit(&description) {
                    refuse(Error::InvalidLuminance, message);
                    return;
                }
                let object = data_init.init(
                    image_description,
                    ImageDescriptionUserData {
                        description: Some(description),
                        informative: false,
                    },
                );
                object.ready(state.color_management().identity(description));
            }
            Request::SetTfNamed { tf } => {
                if params.transfer.is_some() {
                    refuse(Error::AlreadySet, "the transfer function is already set");
                    return;
                }
                match tf {
                    WEnum::Value(tf) if TRANSFER_FUNCTIONS.contains(&tf) => params.transfer = Some(tf),
                    _ => refuse(Error::InvalidTf, "the transfer function was not advertised"),
                }
            }
            Request::SetTfPower { .. } => refuse(Error::UnsupportedFeature, "set_tf_power is not advertised"),
            Request::SetPrimariesNamed { primaries } => {
                if params.primaries.is_some() {
                    refuse(Error::AlreadySet, "the primaries are already set");
                    return;
                }
                match primaries {
                    WEnum::Value(named) if PRIMARIES.contains(&named) => {
                        params.primaries = Chromaticities::of(named).map(|values| (values, Some(named)));
                    }
                    _ => refuse(Error::InvalidPrimariesNamed, "the primaries were not advertised"),
                }
            }
            Request::SetPrimaries {
                r_x,
                r_y,
                g_x,
                g_y,
                b_x,
                b_y,
                w_x,
                w_y,
            } => {
                if params.primaries.is_some() {
                    refuse(Error::AlreadySet, "the primaries are already set");
                    return;
                }
                params.primaries = Some((
                    Chromaticities {
                        red: (r_x, r_y),
                        green: (g_x, g_y),
                        blue: (b_x, b_y),
                        white: (w_x, w_y),
                    },
                    None,
                ));
            }
            Request::SetLuminances {
                min_lum,
                max_lum,
                reference_lum,
            } => {
                if params.luminances.is_some() {
                    refuse(Error::AlreadySet, "the luminances are already set");
                    return;
                }
                let min = f64::from(min_lum) / 10_000.0;
                if f64::from(max_lum) <= min || f64::from(reference_lum) <= min {
                    refuse(
                        Error::InvalidLuminance,
                        "the maximum and the reference white must be above the minimum",
                    );
                    return;
                }
                params.luminances = Some(Luminances {
                    min: min_lum,
                    max: max_lum,
                    reference: reference_lum,
                });
            }
            Request::SetMasteringDisplayPrimaries {
                r_x,
                r_y,
                g_x,
                g_y,
                b_x,
                b_y,
                w_x,
                w_y,
            } => {
                if params.mastering_primaries.is_some() {
                    refuse(Error::AlreadySet, "the mastering display primaries are already set");
                    return;
                }
                params.mastering_primaries = Some(Chromaticities {
                    red: (r_x, r_y),
                    green: (g_x, g_y),
                    blue: (b_x, b_y),
                    white: (w_x, w_y),
                });
            }
            Request::SetMasteringLuminance { min_lum, max_lum } => {
                if params.mastering_luminance.is_some() {
                    refuse(Error::AlreadySet, "the mastering luminance is already set");
                    return;
                }
                if f64::from(max_lum) <= f64::from(min_lum) / 10_000.0 {
                    refuse(
                        Error::InvalidLuminance,
                        "the mastering maximum must be above its minimum",
                    );
                    return;
                }
                params.mastering_luminance = Some((min_lum, max_lum));
            }
            Request::SetMaxCll { max_cll } => {
                if params.max_cll.replace(max_cll).is_some() {
                    refuse(Error::AlreadySet, "max_cll is already set");
                }
            }
            Request::SetMaxFall { max_fall } => {
                if params.max_fall.replace(max_fall).is_some() {
                    refuse(Error::AlreadySet, "max_fall is already set");
                }
            }
            _ => unreachable!("wp_image_description_creator_params_v1 has ten requests"),
        }
    }
}

/// The light-level checks of `create` in version 1: max_fall at most max_cll, and both above the mastering minimum and
/// at most its maximum.
fn light_levels_fit(description: &Description) -> Result<(), &'static str> {
    let (min, max) = description.target_luminance();
    let min = f64::from(min) / 10_000.0;
    let inside = |level: u32| f64::from(level) > min && level <= max;
    if let (Some(cll), Some(fall)) = (description.max_cll, description.max_fall)
        && fall > cll
    {
        return Err("max_fall must not be above max_cll");
    }
    if description.max_cll.is_some_and(|cll| !inside(cll)) {
        return Err("max_cll must be inside the mastering luminance range");
    }
    if description.max_fall.is_some_and(|fall| !inside(fall)) {
        return Err("max_fall must be inside the mastering luminance range");
    }
    Ok(())
}

impl<D> Dispatch2<WpImageDescriptionV1, D> for ImageDescriptionUserData
where
    D: Host + Dispatch<WpImageDescriptionInfoV1, InfoUserData>,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        resource: &WpImageDescriptionV1,
        request: wp_image_description_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_image_description_v1::Request::GetInformation { information } => {
                let Some(description) = self.description else {
                    resource.post_error(
                        wp_image_description_v1::Error::NotReady,
                        "the image description failed and is never ready",
                    );
                    return;
                };
                if !self.informative {
                    resource.post_error(
                        wp_image_description_v1::Error::NoInformation,
                        "get_information is allowed only on the compositor's descriptions",
                    );
                    return;
                }
                let info = data_init.init(information, InfoUserData);
                state.color_management().informing.push((info, description));
            }
            wp_image_description_v1::Request::Destroy => {}
            _ => unreachable!("wp_image_description_v1 has two requests"),
        }
    }
}

impl<D> Dispatch2<WpImageDescriptionInfoV1, D> for InfoUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _resource: &WpImageDescriptionInfoV1,
        _request: smithay::reexports::wayland_protocols::wp::color_management::v1::server::wp_image_description_info_v1::Request,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        unreachable!("wp_image_description_info_v1 has no requests");
    }
}

/// Sends every event of `description` on `info`, then `done`.
fn inform(info: &WpImageDescriptionInfoV1, description: &Description) {
    let Chromaticities {
        red,
        green,
        blue,
        white,
    } = description.primaries;
    info.primaries(red.0, red.1, green.0, green.1, blue.0, blue.1, white.0, white.1);
    if let Some(named) = description.primaries_named {
        info.primaries_named(named);
    }
    info.tf_named(description.transfer);
    let Luminances { min, max, reference } = description.luminances;
    info.luminances(min, max, reference);
    let Chromaticities {
        red,
        green,
        blue,
        white,
    } = description.mastering_primaries.unwrap_or(description.primaries);
    info.target_primaries(red.0, red.1, green.0, green.1, blue.0, blue.1, white.0, white.1);
    let (min, max) = description.target_luminance();
    info.target_luminance(min, max);
    if let Some(cll) = description.max_cll {
        info.target_max_cll(cll);
    }
    if let Some(fall) = description.max_fall {
        info.target_max_fall(fall);
    }
    info.done();
}

/// The surface's record, made on first use.
fn record(states: &SurfaceData) -> &Mutex<SurfaceRecord> {
    states
        .data_map
        .insert_if_missing_threadsafe(|| Mutex::new(SurfaceRecord::default()));
    states
        .data_map
        .get::<Mutex<SurfaceRecord>>()
        .expect("the record was just made")
}

/// Changes the surface's pending description.
fn pending(surface: &WlSurface, description: Option<Description>) {
    with_states(surface, |states| {
        states.cached_state.get::<Cached>().pending().0 = description;
    });
}

/// The object is gone: the description is unset at the next commit and the surface may have a new object.
fn release(surface: &WlSurface) {
    pending(surface, None);
    with_states(surface, |states| {
        if let Ok(mut record) = record(states).lock() {
            record.taken = false;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_primaries_are_the_published_chromaticities() {
        let srgb = Chromaticities::of(NamedPrimaries::Srgb).expect("sRGB");
        assert_eq!(srgb, SRGB_CHROMATICITIES);
        let bt2020 = Chromaticities::of(NamedPrimaries::Bt2020).expect("BT.2020");
        assert_eq!(bt2020.green, (170_000, 797_000));
        for named in PRIMARIES {
            assert!(Chromaticities::of(named).is_some(), "{named:?} is advertised and known");
        }
    }

    #[test]
    fn version_1_light_levels_must_fit_the_mastering_range() {
        let mut hdr10 = Description::named(NamedTransferFunction::St2084Pq, NamedPrimaries::Bt2020);
        hdr10.mastering_luminance = Some((50, 1000));
        hdr10.max_cll = Some(1000);
        hdr10.max_fall = Some(400);
        assert_eq!(light_levels_fit(&hdr10), Ok(()));
        hdr10.max_fall = Some(1200);
        assert!(light_levels_fit(&hdr10).is_err(), "max_fall above max_cll");
        hdr10.max_fall = None;
        hdr10.max_cll = Some(1001);
        assert!(light_levels_fit(&hdr10).is_err(), "max_cll above the mastering maximum");
        hdr10.mastering_luminance = None;
        assert_eq!(
            light_levels_fit(&hdr10),
            Ok(()),
            "PQ's range reaches 10000 without a mastering range"
        );
    }

    #[test]
    fn equal_descriptions_share_an_identity() {
        let mut records = ColorManagement::default();
        let srgb = Description::named(NamedTransferFunction::Srgb, NamedPrimaries::Srgb);
        let pq = Description::named(NamedTransferFunction::St2084Pq, NamedPrimaries::Bt2020);
        let first = records.identity(srgb);
        assert_eq!(records.identity(srgb), first);
        assert_ne!(records.identity(pq), first);
        assert_ne!(first, 0, "identities start at one");
    }
}
