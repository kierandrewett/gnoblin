//! XML protocol `color_representation_v1` (`<protocol name="color_representation_v1">`); interfaces served:
//! `wp_color_representation_manager_v1`.
//!
//! `wp_color_representation_v1`: a client says how its buffer's samples are to be read: the matrix coefficients and range
//! of a YUV buffer (BT.601, BT.709 or BT.2020, narrow or full), how its alpha is stored, and where its chroma samples sit.
//!
//! The renderers convert a two-plane YUV buffer (NV12, P010) to RGB on the GPU with the matrix the surface committed
//! ([`committed`], read by the compositor's surface tree into the layer's source), and with BT.601 in the narrow range
//! when it committed none. The state is double-buffered: it takes effect with the surface's next commit.
//!
//! What is advertised: the alpha mode the compositor composes in, `premultiplied_electrical`, and the coefficient and
//! range pairs [`SUPPORTED`]: `identity` with the full range (what an RGB buffer is) and BT.601, BT.709 and BT.2020 in
//! either range. The chroma location is accepted and kept; the conversion samples chroma at the centre of each 2x2
//! block whatever it says.
//!
//! # Failure modes
//!
//! 1. **Two objects for one surface.** `surface_exists` is posted on the manager; the first object keeps the surface:
//!    `a_surface_has_one_representation` in `gnoblin-wayland`'s `tests/new_globals.rs`.
//! 2. **A pair or alpha mode that was not advertised.** `coefficients` or `alpha_mode` is posted and nothing is set:
//!    `an_unadvertised_pair_is_refused` (what is advertised: `the_manager_advertises_what_it_converts`).
//! 3. **A request after the surface is gone.** `inert` is posted.
//! 4. **Coefficients that cannot describe the committed buffer.** At the commit, `identity` with a YUV buffer, or YUV
//!    coefficients with an RGB one, posts `pixel_format`, as the protocol asks:
//!    `yuv_coefficients_on_an_shm_buffer_are_refused`.
//! 5. **The representation outlives its object.** Destroying the object unsets the state at the next commit.

use std::sync::Mutex;

use smithay::backend::allocator::{Buffer as _, Fourcc};
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::reexports::wayland_protocols::wp::color_representation::v1::server::{
    wp_color_representation_manager_v1::{self, WpColorRepresentationManagerV1},
    wp_color_representation_surface_v1::{
        self, AlphaMode, ChromaLocation, Coefficients, Range, WpColorRepresentationSurfaceV1,
    },
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::{
    BufferAssignment, Cacheable, SurfaceAttributes, SurfaceData, add_pre_commit_hook, with_states,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "wp-color-representation-v1",
    interfaces: &[ServedInterface::new("wp_color_representation_manager_v1", 1)],
    privilege: Privilege::Core,
};

/// The coefficient and range pairs a client may set.
pub const SUPPORTED: [(Coefficients, Range); 7] = [
    (Coefficients::Identity, Range::Full),
    (Coefficients::Bt601, Range::Limited),
    (Coefficients::Bt601, Range::Full),
    (Coefficients::Bt709, Range::Limited),
    (Coefficients::Bt709, Range::Full),
    (Coefficients::Bt2020, Range::Limited),
    (Coefficients::Bt2020, Range::Full),
];

/// The fourccs whose samples are YUV, which only a coefficient other than `identity` describes.
const YUV: [Fourcc; 16] = [
    Fourcc::Nv12,
    Fourcc::Nv21,
    Fourcc::Nv16,
    Fourcc::Nv61,
    Fourcc::Nv24,
    Fourcc::Nv42,
    Fourcc::P010,
    Fourcc::P012,
    Fourcc::P016,
    Fourcc::P210,
    Fourcc::Yuv420,
    Fourcc::Yvu420,
    Fourcc::Yuyv,
    Fourcc::Yvyu,
    Fourcc::Uyvy,
    Fourcc::Vyuy,
];

/// What a surface committed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Representation {
    /// The matrix coefficients and range, `None` while unset.
    pub coefficients: Option<(Coefficients, Range)>,
    /// How the alpha is stored, `None` while unset (premultiplied, electrical).
    pub alpha_mode: Option<AlphaMode>,
    /// Where the chroma samples sit, `None` while unset.
    pub chroma_location: Option<ChromaLocation>,
}

/// The double-buffered state, kept in the surface's cached state.
#[derive(Clone, Copy, Debug, Default)]
struct Cached(Representation);

impl Cacheable for Cached {
    fn commit(&mut self, _handle: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _handle: &DisplayHandle) {
        *into = self;
    }
}

/// What a surface keeps of its representation object: the object, while it lives, and whether the commit check is
/// installed.
#[derive(Debug, Default)]
struct SurfaceRecord {
    object: Option<WpColorRepresentationSurfaceV1>,
    hooked: bool,
}

/// User data of a `wp_color_representation_manager_v1`.
#[derive(Debug)]
pub struct ManagerUserData;

/// User data of a `wp_color_representation_surface_v1`.
#[derive(Debug)]
pub struct SurfaceUserData {
    surface: Weak<WlSurface>,
}

/// Creates the `wp_color_representation_manager_v1` global.
pub fn register<D>(registrar: &Registrar<'_>) -> GlobalId
where
    D: GlobalDispatch<WpColorRepresentationManagerV1, ManagerUserData> + 'static,
{
    registrar
        .display()
        .create_global::<D, WpColorRepresentationManagerV1, _>(1, ManagerUserData)
}

/// What `surface` last committed: [`Representation::default`] (all unset) when it never set anything.
#[must_use]
pub fn committed(surface: &WlSurface) -> Representation {
    with_states(surface, |states| states.cached_state.get::<Cached>().current().0)
}

impl<D> GlobalDispatch2<WpColorRepresentationManagerV1, D> for ManagerUserData
where
    D: Dispatch<WpColorRepresentationManagerV1, ManagerUserData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<WpColorRepresentationManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        let manager = data_init.init(resource, ManagerUserData);
        manager.supported_alpha_mode(AlphaMode::PremultipliedElectrical);
        for (coefficients, range) in SUPPORTED {
            manager.supported_coefficients_and_ranges(coefficients, range);
        }
        manager.done();
    }
}

impl<D> Dispatch2<WpColorRepresentationManagerV1, D> for ManagerUserData
where
    D: Dispatch<WpColorRepresentationSurfaceV1, SurfaceUserData> + 'static,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        resource: &WpColorRepresentationManagerV1,
        request: wp_color_representation_manager_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_color_representation_manager_v1::Request::GetSurface { id, surface } => {
                let taken = with_states(&surface, |states| {
                    record(states).lock().is_ok_and(|record| record.object.is_some())
                });
                if taken {
                    resource.post_error(
                        wp_color_representation_manager_v1::Error::SurfaceExists,
                        "the surface already has a wp_color_representation_surface_v1",
                    );
                    return;
                }
                let object = data_init.init(
                    id,
                    SurfaceUserData {
                        surface: surface.downgrade(),
                    },
                );
                let hook = with_states(&surface, |states| {
                    let Ok(mut record) = record(states).lock() else {
                        return false;
                    };
                    record.object = Some(object);
                    !std::mem::replace(&mut record.hooked, true)
                });
                if hook {
                    add_pre_commit_hook::<D, _>(&surface, |_state, _handle, surface| check_pixel_format(surface));
                }
            }
            wp_color_representation_manager_v1::Request::Destroy => {}
            _ => unreachable!("wp_color_representation_manager_v1 has two requests"),
        }
    }
}

impl<D> Dispatch2<WpColorRepresentationSurfaceV1, D> for SurfaceUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        resource: &WpColorRepresentationSurfaceV1,
        request: wp_color_representation_surface_v1::Request,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        let Ok(surface) = self.surface.upgrade() else {
            if !matches!(request, wp_color_representation_surface_v1::Request::Destroy) {
                resource.post_error(
                    wp_color_representation_surface_v1::Error::Inert,
                    "the surface of this wp_color_representation_surface_v1 is gone",
                );
            }
            return;
        };
        match request {
            wp_color_representation_surface_v1::Request::SetAlphaMode { alpha_mode } => {
                let WEnum::Value(AlphaMode::PremultipliedElectrical) = alpha_mode else {
                    resource.post_error(
                        wp_color_representation_surface_v1::Error::AlphaMode,
                        "only premultiplied_electrical is supported",
                    );
                    return;
                };
                pending(&surface, |state| {
                    state.alpha_mode = Some(AlphaMode::PremultipliedElectrical)
                });
            }
            wp_color_representation_surface_v1::Request::SetCoefficientsAndRange { coefficients, range } => {
                let pair = match (coefficients, range) {
                    (WEnum::Value(coefficients), WEnum::Value(range)) => (coefficients, range),
                    _ => (Coefficients::Identity, Range::Limited),
                };
                if !SUPPORTED.contains(&pair) {
                    resource.post_error(
                        wp_color_representation_surface_v1::Error::Coefficients,
                        "the coefficients and range were not advertised",
                    );
                    return;
                }
                pending(&surface, |state| state.coefficients = Some(pair));
            }
            wp_color_representation_surface_v1::Request::SetChromaLocation { chroma_location } => {
                let WEnum::Value(location) = chroma_location else {
                    resource.post_error(
                        wp_color_representation_surface_v1::Error::ChromaLocation,
                        "the chroma location is not one the protocol names",
                    );
                    return;
                };
                pending(&surface, |state| state.chroma_location = Some(location));
            }
            wp_color_representation_surface_v1::Request::Destroy => release(&surface),
            _ => unreachable!("wp_color_representation_surface_v1 has four requests"),
        }
    }

    fn destroyed(&self, _state: &mut D, _client: ClientId, _resource: &WpColorRepresentationSurfaceV1) {
        if let Ok(surface) = self.surface.upgrade() {
            release(&surface);
        }
    }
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

/// Changes the surface's pending representation.
fn pending(surface: &WlSurface, change: impl FnOnce(&mut Representation)) {
    with_states(surface, |states| {
        change(&mut states.cached_state.get::<Cached>().pending().0)
    });
}

/// The object is gone: the state is unset at the next commit and the surface may have a new object.
fn release(surface: &WlSurface) {
    pending(surface, |state| *state = Representation::default());
    with_states(surface, |states| {
        if let Ok(mut record) = record(states).lock() {
            record.object = None;
        }
    });
}

/// Whether the client's buffer holds YUV samples.
fn is_yuv(buffer: &WlBuffer) -> bool {
    get_dmabuf(buffer).is_ok_and(|dmabuf| YUV.contains(&dmabuf.format().code))
}

/// At a commit: posts `pixel_format` when the coefficients the commit makes current cannot describe the buffer it shows
/// (the one it attaches, or the one the surface keeps).
fn check_pixel_format(surface: &WlSurface) {
    with_states(surface, |states| {
        let Some((coefficients, _)) = states.cached_state.get::<Cached>().pending().0.coefficients else {
            return;
        };
        let yuv = match states.cached_state.get::<SurfaceAttributes>().pending().buffer.as_ref() {
            Some(BufferAssignment::NewBuffer(buffer)) => Some(is_yuv(buffer)),
            Some(BufferAssignment::Removed) => None,
            None => states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|renderer| renderer.lock().ok()?.buffer().map(|buffer| is_yuv(buffer))),
        };
        let Some(yuv) = yuv else { return };
        if yuv == (coefficients == Coefficients::Identity) {
            let object = record(states).lock().ok().and_then(|record| record.object.clone());
            if let Some(object) = object {
                object.post_error(
                    wp_color_representation_surface_v1::Error::PixelFormat,
                    if yuv {
                        "identity coefficients cannot describe a YUV buffer"
                    } else {
                        "YUV coefficients cannot describe an RGB buffer"
                    },
                );
            }
        }
    });
}
