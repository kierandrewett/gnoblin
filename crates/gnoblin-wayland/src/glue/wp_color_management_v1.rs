//! `gnoblin-wayland-wp-color-management-v1`: what a surface's committed image description means to the renderers, and
//! what an output tells clients it expects.
//!
//! A surface's description travels with its layer ([`colour_of`], read where the layer's source is), so the renderer
//! converts that commit's pixels into the output's working space. An output's description is sRGB, or HDR10 (PQ,
//! BT.2020, its SDR white as reference white and its EDID's range as the mastering range) while the backend drives it
//! in HDR; a surface's preferred description is its output's.

use gnoblin_render_frame::colour::{HdrLevels, ImageDescription, Luminances, Primaries, TransferFunction};
use gnoblin_wayland_protocols::wp_color_management_v1::{
    Chromaticities, ColorManagement, Description, Host, Luminances as WireLuminances, NamedPrimaries,
    NamedTransferFunction, committed,
};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::State;

impl Host for State {
    fn output_description(&self, output: &WlOutput) -> Option<Description> {
        self.outputs
            .iter()
            .find(|entry| entry.output.owns(output))
            .map(|entry| output_description(entry.hdr))
    }

    fn preferred_description(&self, surface: &WlSurface) -> Description {
        output_description(self.surface_output_hdr(surface))
    }

    fn color_management(&mut self) -> &mut ColorManagement {
        &mut self.color_management
    }
}

/// What `surface` committed, as the renderers read it: `None` for no description (sRGB).
pub(crate) fn colour_of(surface: &WlSurface) -> Option<ImageDescription> {
    committed(surface).map(|description| image_description(&description))
}

/// What an output driven with `hdr` (or SDR) tells clients it expects.
pub(crate) fn output_description(hdr: Option<HdrLevels>) -> Description {
    let Some(levels) = hdr else {
        return Description::named(NamedTransferFunction::Srgb, NamedPrimaries::Srgb);
    };
    let mut description = Description::named(NamedTransferFunction::St2084Pq, NamedPrimaries::Bt2020);
    description.luminances = WireLuminances {
        min: levels.min,
        max: 10_000,
        reference: levels.sdr_white,
    };
    description.mastering_luminance = Some((levels.min, levels.peak));
    description
}

/// A description on the wire as the renderers read it.
fn image_description(description: &Description) -> ImageDescription {
    let transfer = match description.transfer {
        NamedTransferFunction::ExtSrgb => TransferFunction::ExtSrgb,
        NamedTransferFunction::Gamma22 => TransferFunction::Gamma22,
        NamedTransferFunction::Bt1886 => TransferFunction::Bt1886,
        NamedTransferFunction::ExtLinear => TransferFunction::ExtLinear,
        NamedTransferFunction::St2084Pq => TransferFunction::St2084Pq,
        NamedTransferFunction::Hlg => TransferFunction::Hlg,
        // sRGB, and nothing else reaches here: the protocol refuses a function it did not advertise.
        _ => TransferFunction::Srgb,
    };
    let Chromaticities {
        red,
        green,
        blue,
        white,
    } = description.primaries;
    let xy = |(x, y): (i32, i32)| (f64::from(x) / 1_000_000.0, f64::from(y) / 1_000_000.0);
    let luminances = description.luminances;
    let max_content = description
        .max_cll
        .or(description.mastering_luminance.map(|(_, max)| max))
        .map(f64::from);
    ImageDescription {
        transfer,
        primaries: Primaries {
            rgb: [xy(red), xy(green), xy(blue)],
            white: xy(white),
        },
        luminances: Luminances {
            min: f64::from(luminances.min) / 10_000.0,
            max: f64::from(luminances.max),
            reference: f64::from(luminances.reference).max(f64::MIN_POSITIVE),
        },
        max_content,
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_render_frame::colour::SDR_REFERENCE_WHITE;

    use super::*;

    #[test]
    fn srgb_on_the_wire_is_the_renderers_srgb() {
        let srgb = image_description(&Description::named(NamedTransferFunction::Srgb, NamedPrimaries::Srgb));
        assert_eq!(srgb, ImageDescription::SRGB);
        assert!((srgb.luminances.reference - SDR_REFERENCE_WHITE).abs() < f64::EPSILON);
    }

    #[test]
    fn hdr10_carries_its_levels() {
        let mut hdr10 = Description::named(NamedTransferFunction::St2084Pq, NamedPrimaries::Bt2020);
        hdr10.max_cll = Some(1000);
        let read = image_description(&hdr10);
        assert_eq!(read.transfer, TransferFunction::St2084Pq);
        assert_eq!(read.primaries, Primaries::BT2020);
        assert_eq!(read.max_content, Some(1000.0));
        assert!((read.luminances.reference - 203.0).abs() < f64::EPSILON);
        let hlg = image_description(&Description::named(NamedTransferFunction::Hlg, NamedPrimaries::Bt2020));
        assert_eq!(hlg.transfer, TransferFunction::Hlg);
    }

    #[test]
    fn an_hdr_output_states_hdr10_at_its_sdr_white() {
        assert_eq!(
            output_description(None),
            Description::named(NamedTransferFunction::Srgb, NamedPrimaries::Srgb)
        );
        let levels = HdrLevels {
            sdr_white: 250,
            min: 500,
            peak: 800,
        };
        let hdr = output_description(Some(levels));
        assert_eq!(hdr.transfer, NamedTransferFunction::St2084Pq);
        assert_eq!(hdr.primaries_named, Some(NamedPrimaries::Bt2020));
        assert_eq!(hdr.luminances.reference, 250);
        assert_eq!(hdr.mastering_luminance, Some((500, 800)));
    }
}
