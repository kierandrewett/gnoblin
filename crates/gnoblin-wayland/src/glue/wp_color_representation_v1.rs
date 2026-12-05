//! `gnoblin-wayland-wp-color-representation-v1`: what a surface's committed representation means to the renderers.
//!
//! A surface's source carries the YUV encoding its client committed, so the renderer converts that commit's buffer with
//! the client's matrix ([`gnoblin_render_frame::yuv`]): BT.601, BT.709 or BT.2020, narrow or full range, and BT.601 in
//! the narrow range for a surface that set nothing (or set `identity`, which only an RGB buffer may have).

use gnoblin_render_frame::frame::SurfaceSource;
use gnoblin_render_frame::yuv::{Coefficients, Range, YuvEncoding};
use gnoblin_wayland_protocols::wp_color_representation_v1::{Representation, committed};
use smithay::reexports::wayland_protocols::wp::color_representation::v1::server::wp_color_representation_surface_v1;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

/// The source a frame draws `surface`'s committed `buffer` from, read with the encoding the surface committed and meaning
/// the image description it committed (`wp_color_management_v1`, sRGB when none).
pub(crate) fn source_of(surface: &WlSurface, buffer: WlBuffer) -> SurfaceSource {
    SurfaceSource::of_buffer(
        buffer,
        encoding_of(committed(surface)),
        super::wp_color_management_v1::colour_of(surface),
    )
}

/// The YUV encoding a committed representation names.
fn encoding_of(representation: Representation) -> YuvEncoding {
    use wp_color_representation_surface_v1::{Coefficients as Named, Range as NamedRange};
    let Some((coefficients, range)) = representation.coefficients else {
        return YuvEncoding::default();
    };
    let coefficients = match coefficients {
        Named::Bt709 => Coefficients::Bt709,
        Named::Bt2020 => Coefficients::Bt2020,
        // BT.601, and `identity` (an RGB buffer's, which has no matrix) and any pair not advertised, which the protocol
        // refuses before it is committed.
        _ => Coefficients::Bt601,
    };
    let range = match range {
        NamedRange::Full => Range::Full,
        _ => Range::Narrow,
    };
    YuvEncoding { coefficients, range }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wp_color_representation_surface_v1::{Coefficients as Named, Range as NamedRange};

    #[test]
    fn a_committed_pair_is_the_renderers_encoding_and_nothing_is_bt601_narrow() {
        let of = |pair| {
            encoding_of(Representation {
                coefficients: pair,
                ..Representation::default()
            })
        };
        assert_eq!(of(None), YuvEncoding::default());
        assert_eq!(
            YuvEncoding::default(),
            YuvEncoding {
                coefficients: Coefficients::Bt601,
                range: Range::Narrow
            }
        );
        assert_eq!(
            of(Some((Named::Bt709, NamedRange::Full))),
            YuvEncoding {
                coefficients: Coefficients::Bt709,
                range: Range::Full
            }
        );
        assert_eq!(
            of(Some((Named::Bt2020, NamedRange::Limited))),
            YuvEncoding {
                coefficients: Coefficients::Bt2020,
                range: Range::Narrow
            }
        );
        assert_eq!(
            of(Some((Named::Bt601, NamedRange::Full))),
            YuvEncoding {
                coefficients: Coefficients::Bt601,
                range: Range::Full
            }
        );
    }
}
