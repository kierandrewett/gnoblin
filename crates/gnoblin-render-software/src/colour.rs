//! Colour management on the CPU: a surface whose description is not sRGB is converted into sRGB once per commit
//! ([`gnoblin_render_frame::colour`]).
//!
//! The software renderer composes every output in SDR: its buffer is eight-bit sRGB, and it never drives a display in
//! HDR (an output that asks for it is drawn as an SDR one is, and a backend drives HDR only with a GPU renderer). A
//! surface that describes its pixels as something else (PQ, HLG, Display P3, linear) has them converted with
//! [`ColourTransform::apply`], the CPU twin of the GPU renderers' colour pass, so all three draw the golden `colour` scene
//! alike. The converted bytes are kept for the surface while it shows that commit, as the GPU renderers keep their
//! picture, so a still described surface costs one conversion and not one a frame.
//!
//! # Failure modes
//!
//! 1. **An sRGB surface changes by one code.** No transform, no conversion:
//!    `tests::an_srgb_surface_is_drawn_as_its_bytes`.
//! 2. **The CPU and the GPU disagree.** The golden `colour` scene is checked on this renderer (`tests/golden.rs`).
//! 3. **A converted picture is shown for another commit.** The kept bytes name their commit and transform:
//!    `tests::a_conversion_is_kept_for_its_commit`.

use std::collections::HashMap;

use gnoblin_render_frame::colour::{ColourTransform, ImageDescription};
use gnoblin_render_frame::frame::Surface;

/// The transform that brings `surface`'s pixels into sRGB, or `None` when they are sRGB already.
pub(crate) fn transform_of(surface: &Surface) -> Option<ColourTransform> {
    let source = surface.source.colour()?;
    ColourTransform::between(source, &ImageDescription::SRGB)
}

/// Converts premultiplied `r, g, b, a` pixels with `transform`, on their straight colour, keeping the alpha.
pub(crate) fn convert_pixels(bytes: &mut [u8], transform: &ColourTransform) {
    let (pixels, remainder) = bytes.as_chunks_mut::<4>();
    debug_assert!(remainder.is_empty(), "whole RGBA pixels");
    for pixel in pixels {
        let alpha = pixel[3];
        if alpha == 0 {
            continue;
        }
        let a = f32::from(alpha) / 255.0;
        let straight = [pixel[0], pixel[1], pixel[2]].map(|channel| (f32::from(channel) / 255.0 / a).min(1.0));
        let converted = transform.apply(straight);
        for (channel, value) in pixel.iter_mut().zip(converted) {
            *channel = (value.clamp(0.0, 1.0) * a * 255.0).round() as u8;
        }
    }
}

/// One surface's converted bytes and what they were converted from.
struct Kept {
    commit: u64,
    transform: ColourTransform,
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

/// The converted bytes of the surfaces the renderer drew, by surface.
#[derive(Default)]
pub(crate) struct Conversions {
    kept: HashMap<u64, Kept>,
    /// The surfaces the frame being drawn read.
    drawn: Vec<u64>,
}

impl Conversions {
    /// The bytes of `surface`'s commit `commit`, `width` by `height`, converted with `transform`, if they are kept.
    pub(crate) fn get(&mut self, surface: u64, commit: u64, transform: &ColourTransform) -> Option<(&[u8], u32, u32)> {
        let kept = self.kept.get(&surface)?;
        if kept.commit != commit || kept.transform != *transform {
            return None;
        }
        self.drawn.push(surface);
        Some((&kept.bytes, kept.width, kept.height))
    }

    /// Keeps `bytes` as `surface`'s commit `commit` converted with `transform`.
    pub(crate) fn keep(
        &mut self,
        surface: u64,
        commit: u64,
        transform: ColourTransform,
        size: (u32, u32),
        bytes: &[u8],
    ) {
        let kept = self.kept.entry(surface).or_insert_with(|| Kept {
            commit,
            transform,
            width: size.0,
            height: size.1,
            bytes: Vec::new(),
        });
        kept.commit = commit;
        kept.transform = transform;
        (kept.width, kept.height) = size;
        kept.bytes.clear();
        kept.bytes.extend_from_slice(bytes);
        self.drawn.push(surface);
    }

    /// Ends a frame: the bytes of surfaces it did not draw go.
    pub(crate) fn frame_drawn(&mut self) {
        let drawn = std::mem::take(&mut self.drawn);
        self.kept.retain(|surface, _| drawn.contains(surface));
    }

    /// The bytes held.
    pub(crate) fn bytes(&self) -> u64 {
        self.kept.values().map(|kept| kept.bytes.capacity() as u64).sum()
    }

    /// How many surfaces' conversions are kept.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.kept.len()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gnoblin_render::Effects;
    use gnoblin_render_frame::colour::Primaries;
    use gnoblin_render_frame::frame::{ClientBuffer, ContentKey, Layer, OutputFrame, SurfaceSource};
    use gnoblin_render_frame::shm_client::{BufferSpec, ShmClient};
    use gnoblin_types::{Color, Rect, RectF, Scale, Size};
    use smithay::utils::Transform;

    use super::*;
    use crate::Software;

    /// Display P3 content: the sRGB curve on wider primaries.
    const P3: ImageDescription = ImageDescription {
        primaries: Primaries::DISPLAY_P3,
        ..ImageDescription::SRGB
    };

    /// A 4 by 4 frame that shows `client`'s buffer meaning `description`, as commit `commit` of surface 9, or nothing
    /// but its background without a client.
    fn frame(client: Option<&ShmClient>, description: Option<ImageDescription>, commit: u64) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.set_background(Color::BLACK);
        frame.push_damage(Rect::new(0, 0, 4, 4));
        if let Some(client) = client {
            frame.push_layer(Layer::Surface(Surface {
                source: SurfaceSource::Buffer(ClientBuffer::new(client.buffer(0)).with_colour(description)),
                src: RectF {
                    x: 0.0,
                    y: 0.0,
                    width: 4.0,
                    height: 4.0,
                },
                dst: Rect::new(0, 0, 4, 4),
                transform: Transform::Normal,
                opacity: 1.0,
                tint: Color::WHITE,
                corner_radius: 0.0,
                silhouette: None,
                effects: Effects::new(),
                model: None,
                secure: false,
                content: Some(Arc::new(ContentKey {
                    surface: 9,
                    commit,
                    damage: None,
                })),
            }));
        }
        frame
    }

    #[test]
    fn an_srgb_surface_is_drawn_as_its_bytes() {
        let client = ShmClient::new(vec![BufferSpec::xrgb(4, 4, |_, _| [200, 100, 50, 255])]);
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        for (commit, description) in [None, Some(ImageDescription::SRGB)].into_iter().enumerate() {
            software
                .draw(&frame(Some(&client), description, commit as u64 + 1), Scale::IDENTITY)
                .expect("drawn");
            assert_eq!(software.conversions.held(), 0, "{description:?} is not converted");
            assert_eq!(
                software.screenshot().expect("a readback").colour_at(1, 1),
                Some([200, 100, 50, 255]),
                "{description:?} is its bytes"
            );
        }
    }

    #[test]
    fn a_conversion_is_kept_for_its_commit() {
        let client = ShmClient::new(vec![BufferSpec::xrgb(4, 4, |_, _| [200, 60, 40, 255])]);
        let mut software = Software::new(Size::new(4, 4)).expect("a software renderer");
        software
            .draw(&frame(Some(&client), Some(P3), 1), Scale::IDENTITY)
            .expect("drawn");
        assert_eq!(software.conversions.held(), 1);
        let transform = ColourTransform::between(&P3, &ImageDescription::SRGB).expect("P3 is not sRGB");
        let want = transform
            .apply([200.0 / 255.0, 60.0 / 255.0, 40.0 / 255.0])
            .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8);
        let first = software.screenshot().expect("a readback").colour_at(1, 1);
        assert_eq!(
            first,
            Some([want[0], want[1], want[2], 255]),
            "the pixel is the CPU transform's"
        );
        software
            .draw(&frame(Some(&client), Some(P3), 1), Scale::IDENTITY)
            .expect("drawn again");
        assert_eq!(software.conversions.held(), 1, "the same commit reuses its conversion");
        assert_eq!(software.screenshot().expect("a readback").colour_at(1, 1), first);
        software
            .draw(&frame(None, None, 0), Scale::IDENTITY)
            .expect("drawn without it");
        assert_eq!(
            software.conversions.held(),
            0,
            "a surface no frame draws gives its conversion back"
        );
    }
}
