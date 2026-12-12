//! Colour management on GLES: a surface's picture drawn into its output's working space once per commit, and an HDR
//! output's working space encoded into its HDR10 signal for scan-out ([`gnoblin_render_frame::colour`]).
//!
//! A surface whose description is its output's working space (every sRGB or undescribed surface on any output) is
//! sampled as it is, so nothing here runs for it. Any other surface is drawn by the colour pass (`colour.wgsl`) into a
//! picture of the working storage (`RGBA8` on an SDR output, `RGBA16F` on an HDR one), kept for the surface while it
//! shows that commit with that transform, the way a YUV buffer's picture is kept (`dmabuf.rs`).
//!
//! # Failure modes
//!
//! 1. **An sRGB surface changes by one code.** No transform, no pass: `colour_tests::an_srgb_surface_is_not_converted`.
//! 2. **The pass and the CPU disagree.** The pass draws known codes and is compared with
//!    [`ColourTransform::apply`](gnoblin_render_frame::colour::ColourTransform::apply):
//!    `colour_tests::the_colour_pass_is_the_cpu_transform`, on every GPU the tests run on.
//! 3. **A picture is shown for another commit or another output state.** The kept picture names its commit and its
//!    transform; anything else draws it again: `colour_tests::a_picture_is_drawn_again_for_a_new_transform`.
//! 4. **The signal is wrong at SDR white.** An HDR output's sRGB white leaves the encode as the PQ code of its
//!    `sdr-white-nits`: `colour_tests::an_hdr_output_sends_sdr_white_at_its_level`.
//! 5. **The signal is not the target's picture.** A layer over the background reaches the half-float target and the
//!    signal at the same place, each read back on its own (the signal was once the target upside down):
//!    `colour_tests::an_hdr_output_draws_a_solid_over_its_background`.

use std::collections::HashMap;

use gnoblin_render_frame::colour::{ColourTransform, HdrLevels, ImageDescription};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::ContentKey;
use gnoblin_types::{Rect, Size};

use crate::gl::{Framebuffer, GlContext, QuadPlacement, Storage, Texture};
use crate::{Gles, log};

/// One surface's picture in the working space, and what it was drawn from.
struct Kept {
    commit: u64,
    transform: ColourTransform,
    picture: Framebuffer,
}

/// The pictures of the surfaces a renderer converted.
#[derive(Default)]
pub(crate) struct ColourPictures {
    /// By surface.
    pictures: HashMap<u64, Kept>,
    /// Pictures of layers no surface names, kept until the frame is painted.
    transient: Vec<Framebuffer>,
    /// The surfaces whose picture the frame being painted read.
    drawn: Vec<u64>,
}

impl ColourPictures {
    /// The picture of `key`'s commit drawn with `transform`, if it was made, marked as read by this frame.
    fn of(&mut self, key: &ContentKey, transform: &ColourTransform) -> Option<Texture> {
        let kept = self.pictures.get(&key.surface)?;
        (kept.commit == key.commit && kept.transform == *transform).then(|| {
            self.drawn.push(key.surface);
            kept.picture.texture()
        })
    }

    /// Keeps `picture` for `key`'s commit, and gives back the one it replaces.
    fn keep(&mut self, key: &ContentKey, transform: ColourTransform, picture: Framebuffer, device: &mut GlContext) {
        let kept = Kept {
            commit: key.commit,
            transform,
            picture,
        };
        if let Some(old) = self.pictures.insert(key.surface, kept) {
            device.release(old.picture);
        }
        self.drawn.push(key.surface);
    }

    /// Keeps the picture of `surface` through the frame being painted, which shows its layer without reading it.
    pub(crate) fn shown(&mut self, surface: u64) {
        self.drawn.push(surface);
    }

    /// Ends a painted frame: gives back the pictures of the surfaces it did not draw and the transient ones.
    pub(crate) fn frame_painted(&mut self, device: &mut GlContext) {
        let drawn = std::mem::take(&mut self.drawn);
        let gone: Vec<u64> = self
            .pictures
            .keys()
            .filter(|surface| !drawn.contains(surface))
            .copied()
            .collect();
        for surface in gone {
            if let Some(kept) = self.pictures.remove(&surface) {
                device.release(kept.picture);
            }
        }
        for picture in self.transient.drain(..) {
            device.release(picture);
        }
    }

    /// Gives back every picture: the working storage changed.
    pub(crate) fn clear(&mut self, device: &mut GlContext) {
        for (_, kept) in self.pictures.drain() {
            device.release(kept.picture);
        }
        for picture in self.transient.drain(..) {
            device.release(picture);
        }
        self.drawn.clear();
    }

    /// How many surfaces' pictures are kept.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.pictures.len()
    }

    /// The picture kept for `surface`.
    #[cfg(test)]
    pub(crate) fn picture_of(&self, surface: u64) -> Option<&Framebuffer> {
        self.pictures.get(&surface).map(|kept| &kept.picture)
    }
}

impl Gles {
    /// Drives the output in HDR10 with `hdr`, or in SDR with `None`: an HDR output's target is half floats in its
    /// working space, an SDR one's eight bits. A change of either replaces the target, the blur pair, the average and
    /// every converted picture, because what they hold means something else now, and answers `true`: the next frame is
    /// painted whole. The old target is kept when the new one cannot be made.
    ///
    /// # Errors
    ///
    /// The [`RenderError`] of a target the driver refuses: a context without half-float render targets cannot drive
    /// an HDR output.
    pub(crate) fn set_hdr(&mut self, hdr: Option<HdrLevels>) -> Result<bool, RenderError> {
        if self.hdr == hdr {
            return Ok(false);
        }
        let storage = if hdr.is_some() {
            Storage::Rgba16F
        } else {
            Storage::Rgba8
        };
        let before = self.device.working();
        if storage != before {
            self.device.set_working(storage);
            let target = match self.device.target(self.physical) {
                Ok(target) => target,
                Err(error) => {
                    self.device.set_working(before);
                    log::warn!(area = "render", %error, ?storage, "the output's target cannot be made in this storage");
                    return Err(error);
                }
            };
            let old = std::mem::replace(&mut self.target, target);
            self.device.release(old);
            for scratch in self.scratch.take().into_iter().flatten() {
                self.device.release(scratch);
            }
            if let Some(shown) = self.shown.take() {
                self.device.release(shown);
            }
        }
        self.colour.clear(&mut self.device);
        if let Some(signal) = self.signal.take() {
            self.device.release(signal);
        }
        self.hdr = hdr;
        self.space = hdr.map_or(ImageDescription::SRGB, |levels| levels.working());
        self.stale = true;
        Ok(true)
    }

    /// Encodes the `damage` of an HDR output's target (its working space) into its signal, the HDR10 picture its
    /// scan-out buffers are copied from. A signal made anew (the first frame, a new size) is encoded whole.
    pub(crate) fn encode_signal(&mut self, damage: &[Rect]) -> Result<(), RenderError> {
        let Some(levels) = self.hdr else {
            return Ok(());
        };
        let Some(transform) = ColourTransform::between(&levels.working(), &levels.signal()) else {
            return Ok(());
        };
        let size = self.physical;
        let (signal, fresh) = match self.signal.take() {
            Some(signal) if signal.size() == size => (signal, false),
            old => {
                if let Some(old) = old {
                    self.device.release(old);
                }
                (self.device.picture_target(size, Storage::Rgb10A2)?, true)
            }
        };
        let source = self.target.texture();
        let only = (!fresh).then_some(damage);
        let outcome = self.colour_pass(source, &signal, &transform, only);
        self.signal = Some(signal);
        outcome
    }

    /// The texture the surface pass samples for a layer whose pixels mean `description` (`None` for sRGB): `texture`
    /// itself when they mean what the output's working space does, else its picture in the working space, kept for
    /// `key`'s commit (or until the frame is painted when there is no key). The picture keeps `texture`'s memory order
    /// (the pass reads it bottom row first, as `yuv.wgsl` does), so the layer is mapped as before. A pass that fails is
    /// logged and the layer is drawn unconverted.
    pub(crate) fn in_working_space(
        &mut self,
        texture: Texture,
        description: Option<&ImageDescription>,
        key: Option<&ContentKey>,
    ) -> Texture {
        let source = description.copied().unwrap_or(ImageDescription::SRGB);
        let Some(transform) = ColourTransform::between(&source, &self.space) else {
            return texture;
        };
        if let Some(key) = key
            && let Some(picture) = self.colour.of(key, &transform)
        {
            return picture;
        }
        let (width, height) = texture.size();
        let size = Size::new(width.max(0).unsigned_abs(), height.max(0).unsigned_abs());
        let storage = self.device.working();
        match self.convert_colour(texture, size, &transform, storage) {
            Ok(picture) => {
                let handle = picture.texture();
                match key {
                    Some(key) => self.colour.keep(key, transform, picture, &mut self.device),
                    None => self.colour.transient.push(picture),
                }
                handle
            }
            Err(error) => {
                log::warn!(
                    area = "render",
                    %error,
                    "a surface could not be converted into its output's colour space; it is drawn as sRGB"
                );
                texture
            }
        }
    }

    /// Draws `source`, `size` pixels, into a new picture of `storage` through `transform`, on the GPU. The picture's
    /// memory rows are the source's (see `colour_pass.wgsl`).
    ///
    /// # Errors
    ///
    /// The [`RenderError`] of a target the driver refuses or a draw that fails; nothing is kept then.
    pub(crate) fn convert_colour(
        &mut self,
        source: Texture,
        size: Size,
        transform: &ColourTransform,
        storage: Storage,
    ) -> Result<Framebuffer, RenderError> {
        let picture = self.device.picture_target(size, storage)?;
        match self.colour_pass(source, &picture, transform, None) {
            Ok(()) => Ok(picture),
            Err(error) => {
                self.device.release(picture);
                Err(error)
            }
        }
    }

    /// Runs the colour pass from `source` over `destination`, all of it or the `only` rectangles (the target's pixels,
    /// top row first, as a frame's damage is), replacing what is there. Each pixel is read from the same place of
    /// `source`, which is `destination`'s size.
    pub(crate) fn colour_pass(
        &mut self,
        source: Texture,
        destination: &Framebuffer,
        transform: &ColourTransform,
        only: Option<&[Rect]>,
    ) -> Result<(), RenderError> {
        let Self { device, passes, .. } = self;
        let block: Vec<u8> = transform
            .pack()
            .iter()
            .flatten()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let size = destination.size();
        let whole = [Rect::new(0, 0, size.width, size.height)];
        let rects = only.unwrap_or(&whole);
        device.begin(destination)?;
        device.blend_replace()?;
        let mut drawn = Ok(());
        for rect in rects {
            device.scissor(Some(*rect));
            drawn = device.draw(&passes.colour, &block, whole[0], Some(source), QuadPlacement::FLAT);
            if drawn.is_err() {
                break;
            }
        }
        device.scissor(None);
        device.blend_premultiplied()?;
        device.end()?;
        drawn
    }
}
