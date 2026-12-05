//! How the samples of a two-plane YUV buffer (NV12, P010) become RGB, for the renderers' conversion passes.
//!
//! A hardware video decoder hands the compositor a 4:2:0 picture in two planes: a luma plane, full size, and an
//! interleaved chroma plane at half the size each way. A renderer imports each plane as a texture of its own (`R8` and
//! `GR88` for NV12, `R16` and `GR1616` for P010) and draws the RGB picture into a texture of the buffer's size on the
//! GPU, once per commit, with the matrix [`YuvEncoding::matrix`] gives. Every renderer takes the same matrix, so a GLES
//! and a Vulkan session show the same colours.
//!
//! The encoding is what the client said with `wp_color_representation_surface_v1` (the matrix coefficients and the
//! range), and BT.601 in the narrow ("TV") range when it said nothing: what a decoder that tags nothing produces for
//! standard-definition video and what every other compositor assumes. Chroma is sampled at the centre of each 2x2
//! block of luma, filtered bilinearly.
//!
//! # Failure modes
//!
//! 1. **The wrong channel is read as Cb.** The chroma plane is little-endian `GR88`/`GR1616`: its first sample in
//!    memory is the texture's red channel, and NV12 and P010 put Cb first: `tests::the_red_channel_of_the_chroma_plane_is_cb`.
//! 2. **A 10-bit sample is scaled as a 16-bit one.** P010 keeps its ten bits in the high bits of each 16-bit sample, so
//!    a `R16` texture reads `code * 64 / 65535`; the matrix undoes exactly that:
//!    `tests::ten_bit_narrow_black_and_white_are_exact`.

use smithay::backend::allocator::Fourcc;

/// The matrix coefficients of a YUV picture: which RGB primaries' luma weights made it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Coefficients {
    /// ITU-R BT.601: standard-definition video, and the default.
    #[default]
    Bt601,
    /// ITU-R BT.709: high-definition video.
    Bt709,
    /// ITU-R BT.2020 non-constant luminance: ultra-high-definition video.
    Bt2020,
}

impl Coefficients {
    /// The luma weights of red and blue, `Kr` and `Kb`; green's is what is left.
    fn weights(self) -> (f64, f64) {
        match self {
            Self::Bt601 => (0.299, 0.114),
            Self::Bt709 => (0.2126, 0.0722),
            Self::Bt2020 => (0.2627, 0.0593),
        }
    }
}

/// Which codes of a sample carry the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Range {
    /// Luma from 16 to 235 and chroma from 16 to 240 (scaled for deeper samples): video's range, and the default.
    #[default]
    Narrow,
    /// Every code: luma from 0 to the largest code, chroma centred on half of it.
    Full,
}

/// How a client's YUV samples are to be read as RGB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct YuvEncoding {
    /// The matrix coefficients.
    pub coefficients: Coefficients,
    /// The range of the codes.
    pub range: Range,
}

/// The two planes of a 4:2:0 buffer as textures: the format each plane is sampled as and how its samples hold a code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YuvPlanes {
    /// The format the luma plane is imported as: one channel.
    pub luma: Fourcc,
    /// The format the chroma plane is imported as: two channels, Cb in red and Cr in green.
    pub chroma: Fourcc,
    /// The bits of a code.
    pub bits: u32,
    /// The bits of the sample that holds it, the code in its high bits.
    pub container: u32,
}

impl YuvPlanes {
    /// The planes of `code`, or `None` for a format that is not a two-plane YUV one.
    #[must_use]
    pub fn of(code: Fourcc) -> Option<Self> {
        match code {
            Fourcc::Nv12 => Some(Self {
                luma: Fourcc::R8,
                chroma: Fourcc::Gr88,
                bits: 8,
                container: 8,
            }),
            Fourcc::P010 => Some(Self {
                luma: Fourcc::R16,
                chroma: Fourcc::Gr1616,
                bits: 10,
                container: 16,
            }),
            _ => None,
        }
    }

    /// The size of the chroma plane of a picture `width` by `height`: half each way, rounded up.
    #[must_use]
    pub fn chroma_size(width: u32, height: u32) -> (u32, u32) {
        (width.div_ceil(2), height.div_ceil(2))
    }

    /// How far a chroma texture coordinate moves per unit of luma texture coordinate, across and down: the chroma
    /// plane covers a little more than the picture when a size is odd, so its centre of each 2x2 block is at
    /// `luma * scale`.
    #[must_use]
    pub fn chroma_scale(width: u32, height: u32) -> [f32; 2] {
        let (chroma_width, chroma_height) = Self::chroma_size(width, height);
        [
            width as f32 / (2 * chroma_width.max(1)) as f32,
            height as f32 / (2 * chroma_height.max(1)) as f32,
        ]
    }
}

impl YuvEncoding {
    /// The affine matrix, three rows of four, that takes a pixel's samples `(y, cb, cr, 1)`, each the normalised value
    /// a texture of `planes` reads, to straight red, green and blue (to be clamped to 0..1).
    #[must_use]
    pub fn matrix(self, planes: YuvPlanes) -> [[f32; 4]; 3] {
        let (kr, kb) = self.coefficients.weights();
        let kg = 1.0 - kr - kb;
        // A texture reads `code * 2^(container - bits) / (2^container - 1)`: the code is this multiple of the sample.
        let code_per_sample =
            f64::from((1u32 << planes.container) - 1) / f64::from(1u32 << (planes.container - planes.bits));
        let unit = f64::from(1u32 << (planes.bits - 8));
        let largest = f64::from((1u32 << planes.bits) - 1);
        // Y' = luma_scale * sample + luma_offset, C = chroma_scale * sample + chroma_offset.
        let (luma_scale, luma_offset, chroma_scale, chroma_offset) = match self.range {
            Range::Narrow => (
                code_per_sample / (219.0 * unit),
                -16.0 / 219.0,
                code_per_sample / (224.0 * unit),
                -128.0 / 224.0,
            ),
            Range::Full => (
                code_per_sample / largest,
                0.0,
                code_per_sample / largest,
                -f64::from(1u32 << (planes.bits - 1)) / largest,
            ),
        };
        // R = Y' + 2(1 - Kr) Cr, G = Y' - 2 Kb (1 - Kb) / Kg Cb - 2 Kr (1 - Kr) / Kg Cr, B = Y' + 2(1 - Kb) Cb.
        let rows = [
            [1.0, 0.0, 2.0 * (1.0 - kr)],
            [1.0, -2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg],
            [1.0, 2.0 * (1.0 - kb), 0.0],
        ];
        rows.map(|[luma, cb, cr]| {
            [
                (luma * luma_scale) as f32,
                (cb * chroma_scale) as f32,
                (cr * chroma_scale) as f32,
                (luma * luma_offset + (cb + cr) * chroma_offset) as f32,
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The RGB codes (0-255) a pixel of these codes converts to.
    fn convert(encoding: YuvEncoding, planes: YuvPlanes, codes: [u32; 3]) -> [f32; 3] {
        let per_sample = f64::from(1u32 << (planes.container - planes.bits));
        let largest = f64::from((1u32 << planes.container) - 1);
        let samples = codes.map(|code| (f64::from(code) * per_sample / largest) as f32);
        let matrix = encoding.matrix(planes);
        matrix.map(|row| {
            let value = row[0] * samples[0] + row[1] * samples[1] + row[2] * samples[2] + row[3];
            value.clamp(0.0, 1.0) * 255.0
        })
    }

    fn close(got: [f32; 3], want: [f32; 3]) {
        for (got, want) in got.iter().zip(want) {
            assert!((got - want).abs() < 1.0, "got {got:?}, want {want:?}");
        }
    }

    const NV12: YuvPlanes = YuvPlanes {
        luma: Fourcc::R8,
        chroma: Fourcc::Gr88,
        bits: 8,
        container: 8,
    };

    #[test]
    fn narrow_black_and_white_and_full_black_and_white_are_exact() {
        let narrow = YuvEncoding::default();
        close(convert(narrow, NV12, [16, 128, 128]), [0.0; 3]);
        close(convert(narrow, NV12, [235, 128, 128]), [255.0; 3]);
        let full = YuvEncoding {
            range: Range::Full,
            ..YuvEncoding::default()
        };
        close(convert(full, NV12, [0, 128, 128]), [0.0; 3]);
        close(convert(full, NV12, [255, 128, 128]), [255.0; 3]);
    }

    #[test]
    fn bt601_and_bt709_reds_are_the_published_codes() {
        // Pure red in 8-bit narrow range: BT.601 (81, 90, 240), BT.709 (63, 102, 240).
        close(convert(YuvEncoding::default(), NV12, [81, 90, 240]), [255.0, 0.0, 0.0]);
        let hd = YuvEncoding {
            coefficients: Coefficients::Bt709,
            range: Range::Narrow,
        };
        close(convert(hd, NV12, [63, 102, 240]), [255.0, 0.0, 0.0]);
        // The same codes are not red in the other matrix: the choice matters.
        let wrong = convert(hd, NV12, [81, 90, 240]);
        assert!(wrong[1] > 10.0 || wrong[0] < 245.0, "{wrong:?}");
    }

    #[test]
    fn ten_bit_narrow_black_and_white_are_exact() {
        let planes = YuvPlanes::of(Fourcc::P010).expect("P010 has two planes");
        close(convert(YuvEncoding::default(), planes, [64, 512, 512]), [0.0; 3]);
        close(convert(YuvEncoding::default(), planes, [940, 512, 512]), [255.0; 3]);
        // BT.2020 full-range: the largest code is white.
        let wide = YuvEncoding {
            coefficients: Coefficients::Bt2020,
            range: Range::Full,
        };
        close(convert(wide, planes, [1023, 512, 512]), [255.0; 3]);
    }

    #[test]
    fn the_red_channel_of_the_chroma_plane_is_cb() {
        // Blue in BT.601 narrow range is (41, 240, 110): Cb high. Swapping the channels would make it red.
        let blue = convert(YuvEncoding::default(), NV12, [41, 240, 110]);
        close(blue, [0.0, 0.0, 255.0]);
        assert_eq!(YuvPlanes::of(Fourcc::Nv12), Some(NV12));
        assert_eq!(YuvPlanes::of(Fourcc::Argb8888), None);
    }

    #[test]
    fn odd_sizes_round_the_chroma_plane_up_and_scale_into_it() {
        assert_eq!(YuvPlanes::chroma_size(5, 3), (3, 2));
        let [across, down] = YuvPlanes::chroma_scale(5, 3);
        assert!((across - 5.0 / 6.0).abs() < 1e-6 && (down - 0.75).abs() < 1e-6);
        assert_eq!(YuvPlanes::chroma_scale(4, 2), [1.0, 1.0]);
    }
}
