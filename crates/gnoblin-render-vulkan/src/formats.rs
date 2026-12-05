//! The dmabuf formats the renderer can import and export, and what each is as a Vulkan texture.
//!
//! A DRM fourcc names the byte layout of a pixel in memory. On a little-endian machine `ARGB8888` is blue, green, red, alpha
//! (what `B8G8R8A8_UNORM` reads, the `wl_shm` layout) and `ABGR8888` is red, green, blue, alpha (`R8G8B8A8_UNORM`, the layout
//! of the renderer's own target). The `X` variants carry padding in the fourth byte, which the texture's view reads as one.
//!
//! # Modifiers
//!
//! A device with `VK_EXT_image_drm_format_modifier` and dmabuf memory import imports a client's buffer as an image on the
//! GPU, in every modifier it reports for the format (`import.rs`), and a two-plane YUV buffer (NV12, P010) as one image
//! per plane in the plane's own format ([`plane_format`]). A device without them (lavapipe before Mesa 23) cannot sample
//! a tiled buffer at all; it takes [`linear_formats`] only, through the linear path (design decision 12), which maps the
//! buffer and copies its rows into a texture. `DRM_FORMAT_MOD_INVALID`, an implicit modifier, is never offered. A capture
//! is always written through the linear path, so capture is offered [`linear_formats`] on every device.
//!
//! # Failure modes
//!
//! 1. **A format is read with the wrong channel order.** The table maps each fourcc to the layout its bytes have, and the
//!    tests draw each:  `formats::tests::every_offered_format_has_a_layout`.
//! 2. **An implicit or tiled modifier is accepted and drawn as garbage.** A modifier is offered only when the device says
//!    it imports and samples it, and the linear path checks for linear.

use ash::vk;
use smithay::backend::allocator::{Format, Fourcc, Modifier};

use super::context::{SHM_FORMAT, TARGET_FORMAT};

/// How a fourcc's pixels sit in memory, as a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FormatLayout {
    /// The Vulkan format whose bytes are the fourcc's.
    pub format: vk::Format,
    /// Whether the fourth byte is padding, read as one.
    pub opaque: bool,
}

/// What the renderer imports and exports: four 32-bit layouts, which are what clients, `wl_shm` and the screen copy use.
const OFFERED: [(Fourcc, FormatLayout); 4] = [
    (
        Fourcc::Argb8888,
        FormatLayout {
            format: SHM_FORMAT,
            opaque: false,
        },
    ),
    (
        Fourcc::Xrgb8888,
        FormatLayout {
            format: SHM_FORMAT,
            opaque: true,
        },
    ),
    (
        Fourcc::Abgr8888,
        FormatLayout {
            format: TARGET_FORMAT,
            opaque: false,
        },
    ),
    (
        Fourcc::Xbgr8888,
        FormatLayout {
            format: TARGET_FORMAT,
            opaque: true,
        },
    ),
];

/// The layout of `fourcc`, when the renderer offers it.
pub(super) fn layout(fourcc: Fourcc) -> Option<FormatLayout> {
    OFFERED
        .iter()
        .find(|(offered, _)| *offered == fourcc)
        .map(|(_, layout)| *layout)
}

/// The ten-bit packed formats a client's GPU buffer may have, imported on the GPU only (`import.rs`): `ABGR2101010` is
/// red in the low bits (`A2B10G10R10`), `ARGB2101010` blue (`A2R10G10B10`). They are not offered to the linear path or
/// to captures, which are eight bits.
const TEN_BIT: [(Fourcc, FormatLayout); 4] = [
    (
        Fourcc::Abgr2101010,
        FormatLayout {
            format: vk::Format::A2B10G10R10_UNORM_PACK32,
            opaque: false,
        },
    ),
    (
        Fourcc::Xbgr2101010,
        FormatLayout {
            format: vk::Format::A2B10G10R10_UNORM_PACK32,
            opaque: true,
        },
    ),
    (
        Fourcc::Argb2101010,
        FormatLayout {
            format: vk::Format::A2R10G10B10_UNORM_PACK32,
            opaque: false,
        },
    ),
    (
        Fourcc::Xrgb2101010,
        FormatLayout {
            format: vk::Format::A2R10G10B10_UNORM_PACK32,
            opaque: true,
        },
    ),
];

/// The packed formats a client's GPU buffer is imported in: the offered eight-bit ones and the ten-bit ones.
pub(super) fn import_formats() -> impl Iterator<Item = Fourcc> {
    OFFERED.iter().chain(&TEN_BIT).map(|(fourcc, _)| *fourcc)
}

/// The layout of a packed `fourcc` a client's GPU buffer is imported in ([`import_formats`]), which is also how a
/// scan-out buffer is written (`XRGB2101010` for an HDR output, `scanout.rs`).
pub(super) fn import_layout(fourcc: Fourcc) -> Option<FormatLayout> {
    layout(fourcc).or_else(|| {
        TEN_BIT
            .iter()
            .find(|(offered, _)| *offered == fourcc)
            .map(|(_, layout)| *layout)
    })
}

/// Whether a client's buffer of `fourcc` carries more than eight bits a channel (a ten-bit packed format, or P010), so
/// its texture is made wider than eight bits.
pub(super) fn wide(fourcc: Fourcc) -> bool {
    fourcc == Fourcc::P010 || TEN_BIT.iter().any(|(offered, _)| *offered == fourcc)
}

/// Whether the byte order of `fourcc` is blue first, so a copy to or from the renderer's red-first pixels swaps channels.
pub(super) fn blue_first(fourcc: Fourcc) -> bool {
    matches!(fourcc, Fourcc::Argb8888 | Fourcc::Xrgb8888)
}

/// The format and modifier pairs of the linear path: what a device without modifier import takes from a client, and what a
/// capture may be written to on any device.
#[must_use]
pub fn linear_formats() -> Vec<Format> {
    OFFERED
        .iter()
        .map(|(code, _)| Format {
            code: *code,
            modifier: Modifier::Linear,
        })
        .collect()
}

/// The Vulkan format a plane of a two-plane YUV buffer is imported as: one or two channels of 8 or 16 bits
/// ([`gnoblin_render_frame::yuv::YuvPlanes`] names the fourcc of each plane).
pub(super) fn plane_format(fourcc: Fourcc) -> Option<vk::Format> {
    match fourcc {
        Fourcc::R8 => Some(vk::Format::R8_UNORM),
        Fourcc::Gr88 => Some(vk::Format::R8G8_UNORM),
        Fourcc::R16 => Some(vk::Format::R16_UNORM),
        Fourcc::Gr1616 => Some(vk::Format::R16G16_UNORM),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offered_format_has_a_layout() {
        for format in linear_formats() {
            assert_eq!(format.modifier, Modifier::Linear, "the linear path takes linear only");
            assert!(layout(format.code).is_some(), "{:?}", format.code);
        }
        assert_eq!(layout(Fourcc::Argb8888).map(|layout| layout.opaque), Some(false));
        assert_eq!(layout(Fourcc::Xrgb8888).map(|layout| layout.opaque), Some(true));
        assert_eq!(
            layout(Fourcc::Abgr8888).map(|layout| layout.format),
            Some(TARGET_FORMAT)
        );
        assert_eq!(layout(Fourcc::Argb8888).map(|layout| layout.format), Some(SHM_FORMAT));
        assert!(
            layout(Fourcc::Nv12).is_none(),
            "a multi-plane format has no packed layout"
        );
        assert_eq!(
            plane_format(Fourcc::Gr88),
            Some(vk::Format::R8G8_UNORM),
            "NV12's chroma plane"
        );
        assert_eq!(
            plane_format(Fourcc::R16),
            Some(vk::Format::R16_UNORM),
            "P010's luma plane"
        );
        assert!(blue_first(Fourcc::Xrgb8888) && !blue_first(Fourcc::Abgr8888));
    }
}
