//! What a surface's colours mean and how they become an output's: transfer functions, primaries, luminances, and the
//! one transform every renderer applies to a surface that is not in its output's colour space.
//!
//! A client describes its pixels with `wp_color_management_v1` (an image description: a transfer function, primaries
//! and luminances). An output composes in one working space:
//!
//! - an SDR output in [`ImageDescription::SRGB`]: the sRGB encoding, the sRGB primaries, reference white at 80 cd/m²,
//!   blended in the encoding, which is what a client that describes nothing has always been drawn as;
//! - an HDR output in [`ImageDescription::hdr_working`]: the same primaries and encoding, extended (scRGB-like) past
//!   1.0 and below 0.0, with 1.0 at the output's SDR white, in a half-float target. SDR content, every effect and every
//!   solid colour mean what they mean on an SDR output, and only HDR or wide-gamut surfaces carry values outside
//!   0..1. The scan-out pass then encodes the target into the HDR10 signal ([`ImageDescription::hdr10`]: PQ, BT.2020).
//!
//! A surface whose description is not the output's is converted once per commit, before composition, by
//! [`ColourTransform`]:
//!
//! 1. decode the transfer function to linear light, relative to the surface's reference white;
//! 2. a 3x3 matrix from the surface's primaries to the output's, through CIE XYZ, with a Bradford adaptation when the
//!    white points differ;
//! 3. luminance mapping: the surface's reference white lands on the output's, and what is brighter is compressed into
//!    the output's headroom with the BT.2390 EETF knee (an SDR output has none, so highlights roll off to white);
//! 4. encode with the output's transfer function.
//!
//! The transform is data ([`ColourTransform`], packed for a shader by [`ColourTransform::pack`]): the GPU renderers
//! feed it to their conversion pass (`colour.wgsl`), and [`ColourTransform::apply`] is the same arithmetic on the CPU,
//! which the software renderer draws with and the tests hold the shaders to.
//!
//! # Failure modes
//!
//! 1. **An undescribed or sRGB surface changes by one code.** [`ColourTransform::between`] answers `None` for equal
//!    descriptions and for SDR sRGB content on an HDR output's working space (the same numbers), so nothing is
//!    converted: `tests::the_same_description_needs_no_transform`, `tests::srgb_on_an_hdr_output_is_not_converted`.
//! 2. **A transfer function is wrong at an end or a knee.** Checked against published values: the sRGB knee at
//!    0.04045, PQ's 100 cd/m² at 0.508 and 10000 cd/m² at 1.0, HLG's 1/12 at 0.5:
//!    `tests::the_transfer_functions_meet_their_reference_values`.
//! 3. **Primaries converted the wrong way round.** BT.2020 to sRGB is BT.2087's matrix, and white stays white:
//!    `tests::bt2020_to_srgb_is_the_bt2087_matrix`.
//! 4. **A highlight changes hue on an SDR output.** The luminance mapping scales the three channels by one factor:
//!    `tests::a_bright_highlight_rolls_off_without_changing_hue`.
//! 5. **SDR white is not the configured white on an HDR output.** sRGB 1.0 leaves the scan-out pass as the PQ code of
//!    `sdr-white-nits`: `tests::sdr_white_is_sent_at_the_configured_level`.

/// How code values relate to light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransferFunction {
    /// IEC 61966-2-1 sRGB: linear below 0.04045, a 2.4 power above.
    Srgb,
    /// sRGB extended to negative and above-one values (mirrored about zero), for scRGB-like content.
    ExtSrgb,
    /// A pure 2.2 power.
    Gamma22,
    /// ITU-R BT.1886 for a display with a black of zero: a pure 2.4 power.
    Bt1886,
    /// Linear light, 1.0 at reference white, any value allowed.
    ExtLinear,
    /// SMPTE ST 2084 (PQ): 1.0 is 10000 cd/m², absolute.
    St2084Pq,
    /// ARIB STD-B67 / BT.2100 hybrid log-gamma, scene-referred, shown with a system gamma of 1.2 at 1000 cd/m².
    Hlg,
}

/// The cd/m² of 1.0 in [`TransferFunction::St2084Pq`].
pub const PQ_PEAK: f64 = 10_000.0;

/// The nominal peak of an HLG display (BT.2100's reference), cd/m².
pub const HLG_PEAK: f64 = 1_000.0;

/// HDR reference white, cd/m² (ITU-R BT.2408): where a PQ or HLG picture puts paper white.
pub const HDR_REFERENCE_WHITE: f64 = 203.0;

/// SDR reference white, cd/m² (the sRGB viewing conditions).
pub const SDR_REFERENCE_WHITE: f64 = 80.0;

impl TransferFunction {
    /// The linear light of code value `encoded`, in units of the function's own scale: relative (1.0 = the top code)
    /// for the SDR functions and `ExtLinear`, cd/m² / [`PQ_PEAK`] for PQ, and display light / [`HLG_PEAK`] for HLG.
    #[must_use]
    pub fn decode(self, encoded: f64) -> f64 {
        match self {
            Self::Srgb => srgb_decode(encoded.clamp(0.0, 1.0)),
            Self::ExtSrgb => encoded.signum() * srgb_decode(encoded.abs()),
            Self::Gamma22 => encoded.clamp(0.0, 1.0).powf(2.2),
            Self::Bt1886 => encoded.clamp(0.0, 1.0).powf(2.4),
            Self::ExtLinear => encoded,
            Self::St2084Pq => pq_decode(encoded.clamp(0.0, 1.0)),
            Self::Hlg => hlg_decode(encoded.clamp(0.0, 1.0)),
        }
    }

    /// The code value of linear light `linear`, in the units [`Self::decode`] answers in.
    #[must_use]
    pub fn encode(self, linear: f64) -> f64 {
        match self {
            Self::Srgb => srgb_encode(linear.clamp(0.0, 1.0)),
            Self::ExtSrgb => linear.signum() * srgb_encode(linear.abs()),
            Self::Gamma22 => linear.clamp(0.0, 1.0).powf(1.0 / 2.2),
            Self::Bt1886 => linear.clamp(0.0, 1.0).powf(1.0 / 2.4),
            Self::ExtLinear => linear,
            Self::St2084Pq => pq_encode(linear.clamp(0.0, 1.0)),
            Self::Hlg => hlg_encode(linear.clamp(0.0, 1.0)),
        }
    }

    /// cd/m² of 1.0 of [`Self::decode`] for a description with `luminances`: fixed for PQ and HLG, reference white for
    /// the extended functions (1.0 is reference white, brighter is above it), the maximum for the SDR ones.
    fn unit(self, luminances: &Luminances) -> f64 {
        match self {
            Self::St2084Pq => PQ_PEAK,
            Self::Hlg => HLG_PEAK,
            Self::ExtLinear | Self::ExtSrgb => luminances.reference,
            Self::Srgb | Self::Gamma22 | Self::Bt1886 => luminances.max,
        }
    }

    /// Whether every code value of `self` encodes the same light under `target`: the function itself, or sRGB under its
    /// extension (an extended source may hold values sRGB clamps, so the reverse does not hold).
    fn encodes_the_same_in(self, target: Self) -> bool {
        self == target || (self == Self::Srgb && target == Self::ExtSrgb)
    }

    /// The number a shader switches on (`colour.wgsl`).
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Self::Srgb => 0,
            Self::ExtSrgb => 1,
            Self::Gamma22 => 2,
            Self::Bt1886 => 3,
            Self::ExtLinear => 4,
            Self::St2084Pq => 5,
            Self::Hlg => 6,
        }
    }
}

fn srgb_decode(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_encode(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;

fn pq_decode(v: f64) -> f64 {
    let p = v.powf(1.0 / PQ_M2);
    ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1)
}

fn pq_encode(y: f64) -> f64 {
    let p = y.powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * p) / (1.0 + PQ_C3 * p)).powf(PQ_M2)
}

const HLG_A: f64 = 0.178_832_77;
const HLG_B: f64 = 0.284_668_92;
const HLG_C: f64 = 0.559_910_73;
/// BT.2100's system gamma for a 1000 cd/m² display.
const HLG_GAMMA: f64 = 1.2;

/// Scene light of an HLG signal (the inverse OETF), 0..1.
fn hlg_scene(v: f64) -> f64 {
    if v <= 0.5 {
        v * v / 3.0
    } else {
        (((v - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
    }
}

fn hlg_signal(e: f64) -> f64 {
    if e <= 1.0 / 12.0 {
        (3.0 * e).sqrt()
    } else {
        HLG_A * (12.0 * e - HLG_B).ln() + HLG_C
    }
}

/// Display light of an HLG signal: the OOTF applied per channel (an achromatic approximation of BT.2100's, which
/// scales by the luminance; the per-channel form keeps the transform separable, as every renderer's pass is).
fn hlg_decode(v: f64) -> f64 {
    hlg_scene(v).powf(HLG_GAMMA)
}

fn hlg_encode(display: f64) -> f64 {
    hlg_signal(display.powf(1.0 / HLG_GAMMA))
}

/// The CIE 1931 xy chromaticities of three primaries and a white point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Primaries {
    /// Red, green, blue.
    pub rgb: [(f64, f64); 3],
    /// The white point.
    pub white: (f64, f64),
}

/// D65, the white point of every named primaries but DCI-P3's and XYZ's.
const D65: (f64, f64) = (0.3127, 0.3290);

impl Primaries {
    /// ITU-R BT.709 / sRGB.
    pub const SRGB: Self = Self {
        rgb: [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)],
        white: D65,
    };
    /// ITU-R BT.2020 / BT.2100.
    pub const BT2020: Self = Self {
        rgb: [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)],
        white: D65,
    };
    /// Display P3: the DCI-P3 primaries with a D65 white.
    pub const DISPLAY_P3: Self = Self {
        rgb: [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)],
        white: D65,
    };
    /// SMPTE RP 431-2 (DCI-P3) with its own white.
    pub const DCI_P3: Self = Self {
        rgb: [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)],
        white: (0.314, 0.351),
    };
    /// Adobe RGB (1998).
    pub const ADOBE_RGB: Self = Self {
        rgb: [(0.64, 0.33), (0.21, 0.71), (0.15, 0.06)],
        white: D65,
    };

    /// The matrix from linear RGB in these primaries to CIE XYZ, with the white point at Y = 1.
    #[must_use]
    pub fn to_xyz(&self) -> [[f64; 3]; 3] {
        let column = |(x, y): (f64, f64)| [x / y, 1.0, (1.0 - x - y) / y];
        let [r, g, b] = self.rgb.map(column);
        let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
        let w = column(self.white);
        let s = mul_vec(&invert(&m), w);
        [
            [m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]],
            [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]],
            [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]],
        ]
    }
}

/// The luminances of a description, cd/m².
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Luminances {
    /// The lowest luminance.
    pub min: f64,
    /// The luminance of 1.0 of the transfer function's relative scale (for PQ, what the protocol fixes: 10000).
    pub max: f64,
    /// Reference white.
    pub reference: f64,
}

/// What a surface's or an output's pixels mean.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDescription {
    /// How code values relate to light.
    pub transfer: TransferFunction,
    /// The primaries the RGB values are in.
    pub primaries: Primaries,
    /// The luminances.
    pub luminances: Luminances,
    /// The brightest a pixel of the content is meant to be, cd/m² (the mastering display's maximum, or the content's
    /// light level), when the client said: the knee of the luminance mapping starts below it.
    pub max_content: Option<f64>,
}

impl ImageDescription {
    /// What an SDR output composes in, and what a surface with no description is.
    pub const SRGB: Self = Self {
        transfer: TransferFunction::Srgb,
        primaries: Primaries::SRGB,
        luminances: Luminances {
            min: 0.2,
            max: SDR_REFERENCE_WHITE,
            reference: SDR_REFERENCE_WHITE,
        },
        max_content: None,
    };

    /// The protocol's default luminances for a transfer function (`wp_image_description_creator_params_v1`
    /// `set_luminances` not called): PQ 0.005..10000 with reference 203, HLG 0.005..1000 with 203, everything else
    /// 0.2..80 with 80.
    #[must_use]
    pub fn default_luminances(transfer: TransferFunction) -> Luminances {
        match transfer {
            TransferFunction::St2084Pq => Luminances {
                min: 0.005,
                max: PQ_PEAK,
                reference: HDR_REFERENCE_WHITE,
            },
            TransferFunction::Hlg => Luminances {
                min: 0.005,
                max: HLG_PEAK,
                reference: HDR_REFERENCE_WHITE,
            },
            _ => Luminances {
                min: 0.2,
                max: SDR_REFERENCE_WHITE,
                reference: SDR_REFERENCE_WHITE,
            },
        }
    }

    /// The working space of an HDR output: sRGB primaries and the sRGB curve extended past 1.0 (and mirrored below
    /// 0.0 for colours outside the sRGB gamut), 1.0 at `sdr_white` cd/m², reaching `peak` cd/m² (the display's
    /// maximum) and down to `min`. SDR content is the same numbers here as on an SDR output.
    #[must_use]
    pub fn hdr_working(sdr_white: f64, min: f64, peak: f64) -> Self {
        Self {
            transfer: TransferFunction::ExtSrgb,
            primaries: Primaries::SRGB,
            luminances: Luminances {
                min,
                max: peak.max(sdr_white),
                reference: sdr_white,
            },
            max_content: None,
        }
    }

    /// The HDR10 signal an HDR output's scan-out carries (BT.2100 PQ, BT.2020 primaries), for a display that shows
    /// `min` to `peak` cd/m² and SDR white at `sdr_white`: `luminances.max` is the display's peak, which is where
    /// the luminance mapping into it ends, not PQ's 10000 (the code scale of PQ is fixed whatever it says).
    #[must_use]
    pub fn hdr10(sdr_white: f64, min: f64, peak: f64) -> Self {
        Self {
            transfer: TransferFunction::St2084Pq,
            primaries: Primaries::BT2020,
            ..Self::hdr_working(sdr_white, min, peak)
        }
    }

    /// The brightest the content reaches, relative to its reference white.
    fn content_peak(&self) -> f64 {
        let peak = match self.transfer {
            TransferFunction::St2084Pq => self.max_content.unwrap_or(HLG_PEAK).min(PQ_PEAK),
            TransferFunction::Hlg => HLG_PEAK,
            TransferFunction::ExtLinear | TransferFunction::ExtSrgb => self
                .max_content
                .unwrap_or(self.luminances.max)
                .max(self.luminances.reference),
            _ => self.luminances.max.max(self.luminances.reference),
        };
        peak / self.luminances.reference
    }
}

/// The levels an output driven in HDR10 is built from, whole numbers so an output's state compares exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HdrLevels {
    /// Where SDR white (sRGB 1.0, every effect's and every undescribed surface's white) is shown, cd/m²: the
    /// output section's `sdr-white-nits`.
    pub sdr_white: u32,
    /// The display's minimum luminance, cd/m² times 10000 (from its EDID).
    pub min: u32,
    /// The display's peak luminance, cd/m² (from its EDID).
    pub peak: u32,
}

impl HdrLevels {
    /// The output's working space ([`ImageDescription::hdr_working`]).
    #[must_use]
    pub fn working(&self) -> ImageDescription {
        ImageDescription::hdr_working(
            f64::from(self.sdr_white),
            f64::from(self.min) / 10_000.0,
            f64::from(self.peak),
        )
    }

    /// The signal its scan-out carries ([`ImageDescription::hdr10`]).
    #[must_use]
    pub fn signal(&self) -> ImageDescription {
        ImageDescription::hdr10(
            f64::from(self.sdr_white),
            f64::from(self.min) / 10_000.0,
            f64::from(self.peak),
        )
    }
}

/// The conversion of one description's pixels into another's: what a renderer's conversion pass runs per pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColourTransform {
    /// The source's transfer function, decoded first.
    pub decode: TransferFunction,
    /// Multiplies decoded values so the source's reference white is 1.0.
    pub to_relative: f32,
    /// Linear source RGB to linear destination RGB, row-major.
    pub matrix: [[f32; 3]; 3],
    /// The source's peak over its reference white: where the luminance mapping's input ends.
    pub source_peak: f32,
    /// The destination's peak over its reference white (1.0 for an SDR output: no headroom).
    pub target_peak: f32,
    /// Multiplies mapped values (1.0 = reference white) into the units the destination's function encodes.
    pub from_relative: f32,
    /// The destination's transfer function, encoded last.
    pub encode: TransferFunction,
}

impl ColourTransform {
    /// The transform from `source` to `target`, or `None` when every pixel of `source` already means in `target` what
    /// it says: equal descriptions, or SDR sRGB content in an HDR output's working space.
    #[must_use]
    pub fn between(source: &ImageDescription, target: &ImageDescription) -> Option<Self> {
        if source == target {
            return None;
        }
        let to_xyz = source.primaries.to_xyz();
        let from_xyz = invert(&target.primaries.to_xyz());
        let adapt = bradford(source.primaries.white, target.primaries.white);
        let exact = mul(&from_xyz, &mul(&adapt, &to_xyz));
        let matrix = exact.map(|row| row.map(|value| value as f32));
        let source_unit = source.transfer.unit(&source.luminances);
        let target_unit = target.transfer.unit(&target.luminances);
        let to_relative = source_unit / source.luminances.reference;
        let from_relative = target.luminances.reference / target_unit;
        let source_peak = source.content_peak();
        let target_peak = (target.luminances.max / target.luminances.reference).max(1.0);
        let identity = (0..3)
            .all(|row| (0..3).all(|column| (exact[row][column] - f64::from(u8::from(row == column))).abs() < 1e-9));
        if identity
            && source.transfer.encodes_the_same_in(target.transfer)
            && (to_relative - 1.0).abs() < 1e-9
            && (from_relative - 1.0).abs() < 1e-9
            && source_peak <= target_peak
        {
            return None;
        }
        Some(Self {
            decode: source.transfer,
            to_relative: to_relative as f32,
            matrix,
            source_peak: source_peak as f32,
            target_peak: target_peak as f32,
            from_relative: from_relative as f32,
            encode: target.transfer,
        })
    }

    /// The transform as the conversion pass's uniform block (`GnoblinColour` in `colour.wgsl`): the codes of the two
    /// functions and the two scales, the two peaks, then the matrix's rows, each a `vec4` (std140 and WGSL agree).
    #[must_use]
    pub fn pack(&self) -> [[f32; 4]; 5] {
        let row = |r: [f32; 3]| [r[0], r[1], r[2], 0.0];
        [
            [
                f32::from(self.decode.code()),
                f32::from(self.encode.code()),
                self.to_relative,
                self.from_relative,
            ],
            [self.source_peak, self.target_peak, 0.0, 0.0],
            row(self.matrix[0]),
            row(self.matrix[1]),
            row(self.matrix[2]),
        ]
    }

    /// One pixel's RGB code values (0..1, straight alpha) converted: the CPU form of the conversion pass.
    #[must_use]
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let linear = rgb.map(|value| self.decode.decode(f64::from(value)) * f64::from(self.to_relative));
        let m = self.matrix.map(|row| row.map(f64::from));
        let mapped = mul_vec(&m, linear);
        let mapped = map_luminance(mapped, f64::from(self.source_peak), f64::from(self.target_peak));
        mapped.map(|value| self.encode.encode(value * f64::from(self.from_relative)) as f32)
    }
}

/// Compresses relative linear `rgb` whose peak is `source_peak` into `target_peak` (both over reference white) with
/// the BT.2390 EETF on the largest channel, scaling all three by one factor so the hue holds; values at or below
/// reference white's knee pass unchanged. A source that fits is not touched; negative values (out of the target's
/// gamut) are kept for the encoder to clamp.
#[must_use]
pub fn map_luminance(rgb: [f64; 3], source_peak: f64, target_peak: f64) -> [f64; 3] {
    if source_peak <= target_peak {
        return rgb;
    }
    let largest = rgb[0].max(rgb[1]).max(rgb[2]);
    if largest <= 0.0 {
        return rgb;
    }
    let mapped = eetf(largest, source_peak, target_peak);
    let factor = mapped / largest;
    rgb.map(|value| value * factor)
}

/// BT.2390's EETF in PQ space on a relative luminance `value` of a source reaching `source_peak` shown on a display
/// reaching `target_peak` (all over the same reference white, which is kept).
fn eetf(value: f64, source_peak: f64, target_peak: f64) -> f64 {
    // Normalised to the source's range in PQ, as BT.2390 does, with reference white at HDR_REFERENCE_WHITE.
    let to_pq = |relative: f64| pq_encode((relative * HDR_REFERENCE_WHITE / PQ_PEAK).min(1.0));
    let from_pq = |code: f64| pq_decode(code) * PQ_PEAK / HDR_REFERENCE_WHITE;
    let source_max = to_pq(source_peak);
    let e1 = to_pq(value) / source_max;
    let max_lum = to_pq(target_peak) / source_max;
    let knee = 1.5 * max_lum - 0.5;
    let e2 = if e1 < knee {
        e1
    } else {
        let t = (e1 - knee) / (1.0 - knee);
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (-2.0 * t3 + 3.0 * t2) * max_lum
    };
    from_pq(e2.min(max_lum) * source_max).min(target_peak)
}

/// The Bradford chromatic adaptation from white `from` to white `to`, in XYZ.
fn bradford(from: (f64, f64), to: (f64, f64)) -> [[f64; 3]; 3] {
    if from == to {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    const B: [[f64; 3]; 3] = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let xyz = |(x, y): (f64, f64)| [x / y, 1.0, (1.0 - x - y) / y];
    let source = mul_vec(&B, xyz(from));
    let target = mul_vec(&B, xyz(to));
    let scale = [
        [target[0] / source[0], 0.0, 0.0],
        [0.0, target[1] / source[1], 0.0],
        [0.0, 0.0, target[2] / source[2]],
    ];
    mul(&invert(&B), &mul(&scale, &B))
}

fn mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (column, value) in out_row.iter_mut().enumerate() {
            *value = (0..3).map(|k| a[row][k] * b[k][column]).sum();
        }
    }
    out
}

fn mul_vec(a: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|row| a[row][0] * v[0] + a[row][1] * v[1] + a[row][2] * v[2])
}

fn invert(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let co = [
        [e * i - f * h, c * h - b * i, b * f - c * e],
        [f * g - d * i, a * i - c * g, c * d - a * f],
        [d * h - e * g, b * g - a * h, a * e - b * d],
    ];
    let det = a * co[0][0] + b * co[1][0] + c * co[2][0];
    co.map(|row| row.map(|value| value / det))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) -> bool {
        (a - b).abs() <= tolerance
    }

    #[test]
    fn the_same_description_needs_no_transform() {
        assert_eq!(
            ColourTransform::between(&ImageDescription::SRGB, &ImageDescription::SRGB),
            None
        );
    }

    #[test]
    fn the_transfer_functions_meet_their_reference_values() {
        use TransferFunction as T;
        assert!(close(T::Srgb.decode(0.04045), 0.04045 / 12.92, 1e-12));
        assert!(close(T::Srgb.decode(1.0), 1.0, 1e-12));
        assert!(close(T::Srgb.encode(T::Srgb.decode(0.5)), 0.5, 1e-12));
        // PQ: 100 cd/m² is code 0.508 (BT.2100 table), 10000 is 1.0, 0 is 0.
        assert!(close(T::St2084Pq.encode(100.0 / PQ_PEAK), 0.508, 1e-3));
        assert!(close(T::St2084Pq.decode(1.0), 1.0, 1e-12));
        assert!(close(T::St2084Pq.decode(0.0), 0.0, 1e-12));
        assert!(close(T::St2084Pq.decode(T::St2084Pq.encode(0.0203)), 0.0203, 1e-9));
        // HLG: signal 0.5 is scene light 1/12; the top code is scene light 1.
        assert!(close(hlg_scene(0.5), 1.0 / 12.0, 1e-12));
        assert!(close(hlg_scene(1.0), 1.0, 1e-6));
        assert!(close(T::Hlg.encode(T::Hlg.decode(0.75)), 0.75, 1e-9));
        assert!(close(T::Gamma22.decode(0.5), 0.5f64.powf(2.2), 1e-12));
        assert!(close(T::Bt1886.decode(0.5), 0.5f64.powf(2.4), 1e-12));
        assert!(close(T::ExtSrgb.decode(-0.5), -T::Srgb.decode(0.5), 1e-12));
        assert!(close(T::ExtLinear.decode(1.7), 1.7, 0.0));
    }

    #[test]
    fn bt2020_to_srgb_is_the_bt2087_matrix() {
        let m = mul(&invert(&Primaries::SRGB.to_xyz()), &Primaries::BT2020.to_xyz());
        // ITU-R BT.2087-0, linear BT.2020 to BT.709.
        let expected = [
            [1.6605, -0.5876, -0.0728],
            [-0.1246, 1.1329, -0.0083],
            [-0.0182, -0.1006, 1.1187],
        ];
        for (row, expected_row) in m.iter().zip(expected) {
            for (value, wanted) in row.iter().zip(expected_row) {
                assert!(close(*value, wanted, 2e-4), "{m:?}");
            }
            assert!(close(row.iter().sum(), 1.0, 1e-9), "white stays white: {m:?}");
        }
    }

    #[test]
    fn a_different_white_is_adapted_and_white_stays_white() {
        let to = mul(
            &invert(&Primaries::SRGB.to_xyz()),
            &mul(&bradford(Primaries::DCI_P3.white, D65), &Primaries::DCI_P3.to_xyz()),
        );
        let white = mul_vec(&to, [1.0, 1.0, 1.0]);
        for channel in white {
            assert!(close(channel, 1.0, 1e-3), "{white:?}");
        }
    }

    #[test]
    fn display_p3_red_is_outside_srgb_and_srgb_red_stays_red() {
        let p3 = ImageDescription {
            primaries: Primaries::DISPLAY_P3,
            ..ImageDescription::SRGB
        };
        let transform = ColourTransform::between(&p3, &ImageDescription::SRGB).expect("a transform");
        let red = transform.apply([1.0, 0.0, 0.0]);
        assert!(close(f64::from(red[0]), 1.0, 1e-3), "P3 red clips to sRGB red: {red:?}");
        let middle = transform.apply([0.5, 0.5, 0.5]);
        for channel in middle {
            assert!(close(f64::from(channel), 0.5, 2e-3), "grey stays grey: {middle:?}");
        }
    }

    fn hdr10_content() -> ImageDescription {
        ImageDescription {
            transfer: TransferFunction::St2084Pq,
            primaries: Primaries::BT2020,
            luminances: ImageDescription::default_luminances(TransferFunction::St2084Pq),
            max_content: Some(1000.0),
        }
    }

    #[test]
    fn pq_on_an_sdr_output_keeps_the_midtones_and_rolls_off_white() {
        let transform = ColourTransform::between(&hdr10_content(), &ImageDescription::SRGB).expect("a transform");
        // An SDR output has no headroom, so BT.2390's knee (at 0.66 of the source's PQ range for 1000 cd/m² content)
        // starts below reference white: white rolls off to about 0.91 instead of the 1000 cd/m² highlight clipping.
        let white = transform.apply([transform.encode_white(HDR_REFERENCE_WHITE); 3]);
        assert!(white.iter().all(|channel| (0.88..0.95).contains(channel)), "{white:?}");
        let highlight = transform.apply([transform.encode_white(1000.0); 3]);
        assert!(
            highlight.iter().all(|channel| close(f64::from(*channel), 1.0, 1e-3)),
            "{highlight:?}"
        );
        let dim = transform.apply([transform.encode_white(HDR_REFERENCE_WHITE / 4.0); 3]);
        let expected = TransferFunction::Srgb.encode(0.25);
        assert!(
            close(f64::from(dim[0]), expected, 0.005),
            "below the knee is exact: {dim:?} vs {expected}"
        );
        let mut previous = 0.0;
        for step in 0..=100 {
            let code = transform.encode_white(1000.0 * f64::from(step) / 100.0);
            let value = transform.apply([code; 3])[0];
            assert!(
                value >= previous,
                "the mapping never darkens a brighter pixel: step {step}"
            );
            previous = value;
        }
    }

    #[test]
    fn pq_reference_white_lands_on_sdr_white_on_an_hdr_output() {
        let working = ImageDescription::hdr_working(203.0, 0.05, 1000.0);
        let transform = ColourTransform::between(&hdr10_content(), &working).expect("a transform");
        let white = transform.apply([transform.encode_white(HDR_REFERENCE_WHITE); 3]);
        assert!(
            white.iter().all(|channel| close(f64::from(*channel), 1.0, 1e-3)),
            "{white:?}"
        );
        let highlight = transform.apply([transform.encode_white(1000.0); 3]);
        let expected = TransferFunction::ExtSrgb.encode(1000.0 / 203.0);
        assert!(
            close(f64::from(highlight[0]), expected, 1e-3),
            "1000 fits a 1000 display: {highlight:?}"
        );
        let bright = ImageDescription {
            max_content: Some(4000.0),
            ..hdr10_content()
        };
        let transform = ColourTransform::between(&bright, &working).expect("a transform");
        let top = transform.apply([transform.encode_white(4000.0); 3]);
        assert!(
            close(f64::from(top[0]), expected, 1e-3),
            "4000 is mapped onto the display's 1000: {top:?}"
        );
    }

    #[test]
    fn srgb_on_an_hdr_output_is_not_converted() {
        let working = ImageDescription::hdr_working(203.0, 0.05, 1000.0);
        assert_eq!(ColourTransform::between(&ImageDescription::SRGB, &working), None);
        let hlg = ImageDescription {
            transfer: TransferFunction::Hlg,
            primaries: Primaries::BT2020,
            luminances: ImageDescription::default_luminances(TransferFunction::Hlg),
            max_content: None,
        };
        assert!(ColourTransform::between(&hlg, &working).is_some());
        let p3 = ImageDescription {
            primaries: Primaries::DISPLAY_P3,
            ..ImageDescription::SRGB
        };
        let transform = ColourTransform::between(&p3, &working).expect("wide gamut is converted");
        let red = transform.apply([1.0, 0.0, 0.0]);
        assert!(
            red[0] > 1.0 && red[1] < 0.0,
            "P3 red is outside sRGB and kept, not clipped: {red:?}"
        );
    }

    #[test]
    fn sdr_white_is_sent_at_the_configured_level() {
        for sdr_white in [203.0, 300.0] {
            let working = ImageDescription::hdr_working(sdr_white, 0.05, 1000.0);
            let signal = ImageDescription::hdr10(sdr_white, 0.05, 1000.0);
            let transform = ColourTransform::between(&working, &signal).expect("the scan-out encode");
            let white = transform.apply([1.0; 3]);
            let expected = TransferFunction::St2084Pq.encode(sdr_white / PQ_PEAK);
            for channel in white {
                assert!(close(f64::from(channel), expected, 1e-4), "{white:?} vs {expected}");
            }
            let black = transform.apply([0.0; 3]);
            assert!(black.iter().all(|channel| *channel < 1e-3), "{black:?}");
            let packed = transform.pack();
            assert_eq!(
                packed[0][..2],
                [1.0, 5.0],
                "decode extended sRGB, encode PQ: {packed:?}"
            );
        }
    }

    #[test]
    fn a_bright_highlight_rolls_off_without_changing_hue() {
        let mapped = map_luminance([4.0, 2.0, 1.0], 5.0, 1.0);
        assert!(mapped[0] <= 1.0 + 1e-9, "{mapped:?}");
        assert!(close(mapped[0] / mapped[1], 2.0, 1e-9) && close(mapped[1] / mapped[2], 2.0, 1e-9));
        assert_eq!(
            map_luminance([0.5, 0.2, 0.1], 0.8, 1.0),
            [0.5, 0.2, 0.1],
            "what fits is untouched"
        );
        let below_knee = map_luminance([0.2, 0.2, 0.2], 5.0, 1.0);
        assert!(close(below_knee[0], 0.2, 0.02), "{below_knee:?}");
    }

    impl ColourTransform {
        /// The PQ code of `nits` (test helper).
        fn encode_white(&self, nits: f64) -> f32 {
            TransferFunction::St2084Pq.encode(nits / PQ_PEAK) as f32
        }
    }
}
