//! The textures of client buffers and pictures: kept between frames, and uploaded again only where the pixels changed.
//!
//! A surface layer that carries a [`ContentKey`] keeps one texture under the key's surface. What a frame has to do for it
//! follows from the key and what is kept:
//!
//! | Kept for the surface                                 | The frame                                               |
//! | ---------------------------------------------------- | ------------------------------------------------------- |
//! | the same commit, of the same shape                   | nothing: the texture is drawn as it is                  |
//! | the commit before, of the same shape, and its damage | writes the damaged rectangles of the buffer or picture  |
//! | anything else, or nothing                            | uploads the whole buffer or picture into a new texture  |
//!
//! A layer without a key (a source nobody tracks), the overlay and the cursor are uploaded whole for the frame alone.
//!
//! A texture is given back after a frame that neither drew a layer of its surface nor left one alone because no damage
//! reached it: the surface is gone from the output.
//!
//! # Failure modes
//!
//! 1. **A texture shows an older picture than the surface has.** The commit it holds is kept with it, and a commit that
//!    is not the next one, a new size or layout, or a commit without known damage is uploaded whole:
//!    `tests::a_kept_client_texture_is_written_where_the_next_commit_damaged_it`.
//! 2. **A partial write reaches outside the texture.** The rectangles are clipped to the buffer first, and a buffer whose
//!    size no longer matches the texture's is uploaded whole (`GlContext::write_shm`).
//! 3. **A surface the damage skipped loses its texture.** A layer no damage reaches is not imported, but its surface is
//!    still marked as shown, so the next frame that reaches it finds the texture:
//!    `tests::a_kept_picture_is_uploaded_once_per_commit`.

use std::collections::HashMap;
use std::sync::Arc;

use gnoblin_render_frame::frame::ContentKey;
use gnoblin_render_frame::shm::ShmShape;
use gnoblin_types::{Rect, Size};
use smithay::backend::renderer::gles::GlesTexture;

/// More damage rectangles than this, or damage that covers half the buffer, is uploaded as the whole buffer.
const MAX_DAMAGE_RECTS: usize = 32;

/// What a kept texture was made from: its size and, for a client's buffer, its layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A `wl_shm` buffer.
    Shm(ShmShape),
    /// A bitmap of premultiplied pixels: a snapshot, a buffer node's picture.
    Picture(Size),
}

impl Shape {
    /// The width and height of the pixels, in pixels.
    fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Shm(shape) => (shape.width, shape.height),
            Self::Picture(size) => (size.width, size.height),
        }
    }
}

/// What a frame does for a keyed layer's pixels.
pub(crate) enum Plan {
    /// The kept texture holds this commit: draw it.
    Keep(GlesTexture),
    /// The kept texture holds the commit before: write these rectangles of the buffer or picture into it, then draw it.
    Write(GlesTexture, Arc<[Rect]>),
    /// Upload the pixels whole and keep the texture ([`Uploads::keep`]).
    Whole,
}

/// A texture and the commit of the surface it shows.
struct Kept {
    commit: u64,
    shape: Shape,
    texture: GlesTexture,
}

/// The kept textures of one renderer, by surface.
#[derive(Default)]
pub(crate) struct Uploads {
    kept: HashMap<u64, Kept>,
    /// The surfaces the frame being painted showed, whether it drew them or left them alone.
    shown: Vec<u64>,
    /// How many whole uploads were kept, for the tests.
    #[cfg(test)]
    pub(crate) whole: u64,
    /// How many commits were written into a kept texture as their damage, for the tests.
    #[cfg(test)]
    pub(crate) written: u64,
    /// How many bytes of pixels the whole uploads and the written damage carried to the GPU, for the tests.
    #[cfg(test)]
    pub(crate) bytes: u64,
}

impl Uploads {
    /// What the layer of `key`, made of pixels of `shape`, needs this frame. Marks its surface as shown.
    pub(crate) fn plan(&mut self, key: &ContentKey, shape: Shape) -> Plan {
        self.shown.push(key.surface);
        let Some(kept) = self.kept.get(&key.surface).filter(|kept| kept.shape == shape) else {
            return Plan::Whole;
        };
        if kept.commit == key.commit {
            return Plan::Keep(kept.texture.clone());
        }
        let (width, height) = shape.dimensions();
        match &key.damage {
            Some(damage) if kept.commit.checked_add(1) == Some(key.commit) && small(damage, width, height) => {
                Plan::Write(kept.texture.clone(), Arc::clone(damage))
            }
            _ => Plan::Whole,
        }
    }

    /// Keeps `texture` as `key`'s commit of pixels of `shape`, uploaded whole.
    pub(crate) fn keep(&mut self, key: &ContentKey, shape: Shape, texture: GlesTexture) {
        #[cfg(test)]
        {
            self.whole += 1;
            let (width, height) = shape.dimensions();
            self.bytes += u64::from(width) * u64::from(height) * 4;
        }
        self.kept.insert(
            key.surface,
            Kept {
                commit: key.commit,
                shape,
                texture,
            },
        );
    }

    /// Records that the kept texture of `key`'s surface now holds `key`'s commit: its damage was written into it.
    pub(crate) fn written(&mut self, key: &ContentKey) {
        #[cfg(test)]
        {
            self.written += 1;
            if let (Some(kept), Some(damage)) = (self.kept.get(&key.surface), &key.damage) {
                let (width, height) = kept.shape.dimensions();
                let buffer = Rect::new(0, 0, width, height);
                self.bytes += damage
                    .iter()
                    .filter_map(|rect| rect.intersection(buffer))
                    .map(|rect| u64::from(rect.width) * u64::from(rect.height) * 4)
                    .sum::<u64>();
            }
        }
        if let Some(kept) = self.kept.get_mut(&key.surface) {
            kept.commit = key.commit;
        }
    }

    /// Forgets the texture of `surface`: a write into it failed part way, so what it holds is not known.
    pub(crate) fn forget(&mut self, surface: u64) {
        self.kept.remove(&surface);
    }

    /// Marks `surface` as shown by the frame being painted without its pixels being read: no damage reached its layer.
    pub(crate) fn shown(&mut self, surface: u64) {
        self.shown.push(surface);
    }

    /// Ends a painted frame: gives back the textures of the surfaces it did not show.
    pub(crate) fn frame_painted(&mut self) {
        let Self { kept, shown, .. } = self;
        kept.retain(|surface, _| shown.contains(surface));
        shown.clear();
    }

    /// How many surfaces' textures are kept.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.kept.len()
    }
}

/// Whether `damage` is few enough rectangles over little enough of a `width` by `height` buffer that writing them beats
/// uploading it whole.
fn small(damage: &[Rect], width: u32, height: u32) -> bool {
    let area: u64 = damage
        .iter()
        .map(|rect| u64::from(rect.width) * u64::from(rect.height))
        .sum();
    damage.len() <= MAX_DAMAGE_RECTS && area.saturating_mul(2) < u64::from(width) * u64::from(height)
}
