//! The EDID base block (identity, physical size, the preferred mode, the panel's chromaticity) and what a CTA-861
//! extension block says of HDR (its HDR static metadata and colorimetry data blocks).

use crate::mode::DisplayMode;
use crate::physical::PhysicalSize;

/// The length of an EDID base block.
const BASE_BLOCK: usize = 128;

/// The eight-byte header every base block starts with.
const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

/// The tag of a CTA-861 extension block.
const CTA_TAG: u8 = 0x02;

/// The data block tag whose first payload byte is an extended tag.
const EXTENDED_TAG: u8 = 7;

/// The extended tag of the colorimetry data block.
const COLORIMETRY: u8 = 5;

/// The extended tag of the HDR static metadata data block.
const HDR_STATIC_METADATA: u8 = 6;

/// The first byte of the four 18-byte descriptors.
const DESCRIPTORS: usize = 54;

/// The length of one descriptor.
const DESCRIPTOR_LENGTH: usize = 18;

/// Why a block could not be read.
///
/// The parser refuses a block rather than salvaging part of it: identity taken
/// from a block whose checksum does not add up is a vendor name for the wrong
/// monitor, which is worse than no name at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EdidError {
    /// The bytes are shorter than a base block.
    TooShort {
        /// How many bytes were supplied.
        length: usize,
    },
    /// The eight-byte header is not an EDID block header.
    BadHeader,
    /// The bytes do not sum to zero modulo 256, so the block is corrupt.
    Checksum,
}

/// The colour primaries and white point the base block reports (bytes 25 to 34), each CIE 1931 coordinate in 1024ths.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Chromaticity {
    /// Red `(x, y)`.
    pub red: (u16, u16),
    /// Green `(x, y)`.
    pub green: (u16, u16),
    /// Blue `(x, y)`.
    pub blue: (u16, u16),
    /// The white point `(x, y)`.
    pub white: (u16, u16),
}

/// What a monitor says of HDR in a CTA-861 extension: its HDR static metadata data block (CTA-861-G 7.5.13) and, when
/// it has one, its colorimetry data block.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct HdrStatic {
    /// Whether it takes the SMPTE ST 2084 (PQ) transfer function: what an HDR10 signal is.
    pub pq: bool,
    /// Whether it takes HLG.
    pub hlg: bool,
    /// The desired content maximum luminance, cd/m², when the block carries it.
    pub max_luminance: Option<u32>,
    /// The desired content maximum frame-average luminance, cd/m², when the block carries it.
    pub max_frame_average: Option<u32>,
    /// The desired content minimum luminance in 10000ths of a cd/m², when the block carries it (it is a fraction of
    /// the maximum, so it needs that too).
    pub min_luminance: Option<u32>,
    /// Whether the colorimetry data block lists BT.2020 RGB, the `Colorspace` an HDR10 signal is sent in.
    pub bt2020_rgb: bool,
}

/// What a monitor reported about itself in its EDID.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Edid {
    /// The manufacturer's three-letter code, when the block encodes one.
    pub manufacturer: Option<String>,
    /// The manufacturer's product code.
    pub product_code: u16,
    /// The numeric serial number, when the block carries a non-zero one.
    pub serial: Option<u32>,
    /// The panel size, zero on an axis the block does not report.
    pub physical: PhysicalSize,
    /// The monitor name descriptor, when the block carries one.
    pub name: Option<String>,
    /// The first detailed timing, which is the monitor's preferred mode.
    pub preferred_mode: Option<DisplayMode>,
    /// The panel's primaries and white point, `None` when the block leaves them all zero.
    pub chromaticity: Option<Chromaticity>,
    /// The HDR static metadata block of the first CTA-861 extension that has one; `None` for a monitor that says
    /// nothing of HDR.
    pub hdr: Option<HdrStatic>,
}

impl Edid {
    /// A stable text for the monitor, `MAN:product:serial`, for keying a saved profile: the same panel gives the same
    /// text on every port and after every reboot. `None` when the block names neither a maker nor a product, because
    /// a profile keyed by nothing would match every monitor.
    #[must_use]
    pub fn identity(&self) -> Option<String> {
        if self.manufacturer.is_none() && self.product_code == 0 {
            return None;
        }
        Some(format!(
            "{}:{:04x}:{}",
            self.manufacturer.as_deref().unwrap_or("???"),
            self.product_code,
            self.serial.map_or_else(String::new, |serial| serial.to_string())
        ))
    }

    /// Reads the base block.
    ///
    /// Every field is optional because monitors leave parts of the block empty,
    /// and a caller that needs one of them has to say what to do without it. The
    /// only hard requirements are the header and the checksum, which is how a
    /// truncated read or a block from another device is caught before it names the
    /// wrong monitor.
    pub fn parse(bytes: &[u8]) -> Result<Self, EdidError> {
        if bytes.len() < BASE_BLOCK {
            return Err(EdidError::TooShort { length: bytes.len() });
        }
        let block = &bytes[..BASE_BLOCK];
        if block[..HEADER.len()] != HEADER {
            return Err(EdidError::BadHeader);
        }
        if block.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
            return Err(EdidError::Checksum);
        }

        let manufacturer_code = u16::from_be_bytes([block[8], block[9]]);
        let product_code = u16::from_le_bytes([block[10], block[11]]);
        let serial_raw = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
        let physical = PhysicalSize::new(u32::from(block[21]) * 10, u32::from(block[22]) * 10);

        let mut name = None;
        let mut preferred_mode = None;
        for index in 0..4 {
            let start = DESCRIPTORS + index * DESCRIPTOR_LENGTH;
            let descriptor = &block[start..start + DESCRIPTOR_LENGTH];
            if is_display_descriptor(descriptor) {
                if descriptor[3] == 0xFC && name.is_none() {
                    name = monitor_name(&descriptor[5..]);
                }
            } else if preferred_mode.is_none() {
                preferred_mode = detailed_timing(descriptor);
            }
        }

        Ok(Self {
            manufacturer: manufacturer_name(manufacturer_code),
            product_code,
            serial: (serial_raw != 0).then_some(serial_raw),
            physical,
            name,
            preferred_mode,
            chromaticity: chromaticity(block),
            hdr: hdr_static(bytes),
        })
    }
}

/// Whether an 18-byte descriptor is a display descriptor rather than a timing.
///
/// The encoding is a zero pixel clock followed by a non-zero tag in byte 3: a zero
/// pixel clock with a zero tag is an unused slot, which has nothing to read.
fn is_display_descriptor(descriptor: &[u8]) -> bool {
    descriptor[0] == 0 && descriptor[1] == 0 && descriptor[3] != 0
}

/// The base block's chromaticity: two low bits of each coordinate in bytes 25 and 26, the high eight in 27 to 34.
fn chromaticity(block: &[u8]) -> Option<Chromaticity> {
    let low = u16::from(block[25]) << 8 | u16::from(block[26]);
    // Red x, red y, green x, green y, blue x, blue y, white x, white y: the low bits run from the top of byte 25.
    let coordinate = |index: usize| u16::from(block[27 + index]) << 2 | ((low >> (14 - 2 * index)) & 3);
    let found = Chromaticity {
        red: (coordinate(0), coordinate(1)),
        green: (coordinate(2), coordinate(3)),
        blue: (coordinate(4), coordinate(5)),
        white: (coordinate(6), coordinate(7)),
    };
    (found != Chromaticity::default()).then_some(found)
}

/// The first CTA-861 extension's HDR static metadata, with the BT.2020 RGB bit of a colorimetry block of the same
/// extension. An extension whose checksum does not add up is skipped, as is one cut short.
fn hdr_static(bytes: &[u8]) -> Option<HdrStatic> {
    let extensions = usize::from(bytes[126]);
    for index in 1..=extensions {
        let Some(block) = bytes.get(index * BASE_BLOCK..(index + 1) * BASE_BLOCK) else {
            break;
        };
        if block[0] != CTA_TAG || block.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
            continue;
        }
        // The data block collection runs from byte 4 to the first detailed timing, at the offset in byte 2.
        let end = usize::from(block[2]).min(BASE_BLOCK - 1);
        let mut hdr = None;
        let mut bt2020_rgb = false;
        let mut at = 4;
        while at < end {
            let tag = block[at] >> 5;
            let length = usize::from(block[at] & 0x1F);
            let Some(payload) = block.get(at + 1..at + 1 + length).filter(|_| at + 1 + length <= end) else {
                break;
            };
            if tag == EXTENDED_TAG && !payload.is_empty() {
                match payload[0] {
                    HDR_STATIC_METADATA if payload.len() >= 3 => hdr = Some(read_hdr_static(payload)),
                    COLORIMETRY if payload.len() >= 2 => bt2020_rgb = payload[1] & 0x80 != 0,
                    _ => {}
                }
            }
            at += 1 + length;
        }
        if let Some(mut found) = hdr {
            found.bt2020_rgb = bt2020_rgb;
            return Some(found);
        }
    }
    None
}

/// An HDR static metadata data block's payload (extended tag first): the transfer functions, then the optional luminance
/// code values (CTA-861-G 7.5.13: maximum `50 * 2^(cv / 32)` cd/m², minimum `max * (cv / 255)^2 / 100`).
fn read_hdr_static(payload: &[u8]) -> HdrStatic {
    let eotf = payload[1];
    let max = payload.get(3).map(|code| 50.0 * 2_f64.powf(f64::from(*code) / 32.0));
    let frame_average = payload.get(4).map(|code| 50.0 * 2_f64.powf(f64::from(*code) / 32.0));
    let min = payload
        .get(5)
        .zip(max)
        .map(|(code, max)| max * (f64::from(*code) / 255.0).powi(2) / 100.0);
    HdrStatic {
        pq: eotf & 0x04 != 0,
        hlg: eotf & 0x08 != 0,
        max_luminance: max.map(|nits| nits.round() as u32),
        max_frame_average: frame_average.map(|nits| nits.round() as u32),
        min_luminance: min.map(|nits| (nits * 10_000.0).round() as u32),
        bt2020_rgb: false,
    }
}

/// Decodes the three five-bit letters of the manufacturer id.
///
/// A code with a zero or out-of-range letter is a monitor that did not set one,
/// so it yields no name rather than replacement characters.
fn manufacturer_name(code: u16) -> Option<String> {
    let mut name = String::with_capacity(3);
    for shift in [10, 5, 0] {
        let letter = ((code >> shift) & 0x1F) as u8;
        if !(1..=26).contains(&letter) {
            return None;
        }
        name.push(char::from(b'A' + letter - 1));
    }
    Some(name)
}

/// Reads an ASCII monitor name descriptor, which is space padded.
fn monitor_name(bytes: &[u8]) -> Option<String> {
    let mut name = String::new();
    for byte in bytes {
        if *byte == 0x00 || *byte == 0x0A {
            break;
        }
        if !(0x20..=0x7E).contains(byte) {
            return None;
        }
        name.push(char::from(*byte));
    }
    let trimmed = name.trim_end();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Reads a detailed timing descriptor as a mode.
///
/// The refresh rate comes from the pixel clock and the total blanking, both of
/// which the descriptor carries, so 59.94 Hz stays 59.94 Hz instead of being
/// rounded to 60 and selecting a different mode than the monitor prefers.
fn detailed_timing(descriptor: &[u8]) -> Option<DisplayMode> {
    let pixel_clock_10khz = u32::from(u16::from_le_bytes([descriptor[0], descriptor[1]]));
    if pixel_clock_10khz == 0 {
        return None;
    }
    let horizontal_active = u32::from(descriptor[2]) | (u32::from(descriptor[4] & 0xF0) << 4);
    let horizontal_blank = u32::from(descriptor[3]) | (u32::from(descriptor[4] & 0x0F) << 8);
    let vertical_active = u32::from(descriptor[5]) | (u32::from(descriptor[7] & 0xF0) << 4);
    let vertical_blank = u32::from(descriptor[6]) | (u32::from(descriptor[7] & 0x0F) << 8);
    let horizontal_total = u64::from(horizontal_active) + u64::from(horizontal_blank);
    let vertical_total = u64::from(vertical_active) + u64::from(vertical_blank);
    if horizontal_active == 0 || vertical_active == 0 || horizontal_total == 0 || vertical_total == 0 {
        return None;
    }
    // Pixel clock is in 10 kHz units, and millihertz is a thousandth of a hertz.
    let numerator = u64::from(pixel_clock_10khz) * 10_000 * 1_000;
    let refresh_mhz = numerator / (horizontal_total * vertical_total);
    Some(DisplayMode::new(
        horizontal_active,
        vertical_active,
        u32::try_from(refresh_mhz).unwrap_or(u32::MAX),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manufacturer_code_decodes_to_three_letters() {
        let code = (u16::from(b'D' - 64) << 10) | (u16::from(b'E' - 64) << 5) | u16::from(b'L' - 64);
        assert_eq!(manufacturer_name(code).as_deref(), Some("DEL"));
        assert_eq!(manufacturer_name(0), None);
        assert_eq!(manufacturer_name(0x7FFF), None);
    }

    #[test]
    fn a_preferred_timing_becomes_a_mode_at_its_real_refresh_rate() {
        // 1920x1080 at 148.5 MHz over 2200x1125 totals is exactly 60 Hz.
        let descriptor = [
            0x02, 0x3A, 0x80, 0x18, 0x71, 0x38, 0x2D, 0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(detailed_timing(&descriptor), Some(DisplayMode::new(1920, 1080, 60_000)));
        assert_eq!(detailed_timing(&[0; 18]), None);
    }

    #[test]
    fn a_name_descriptor_is_read_to_its_first_padding_byte() {
        let mut bytes = [0x20_u8; 13];
        bytes[..3].copy_from_slice(b"ABC");
        bytes[12] = 0x00;
        assert_eq!(monitor_name(&bytes).as_deref(), Some("ABC"));
        assert_eq!(monitor_name(&[0x0A; 13]), None);
    }

    /// A base block naming the sRGB primaries (BT.709, D65) and one CTA-861 extension holding `data` as its data block
    /// collection; both checksums fixed up.
    fn with_extension(data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0_u8; 256];
        bytes[..8].copy_from_slice(&HEADER);
        // Red (0.640, 0.330), green (0.300, 0.600), blue (0.150, 0.060), white (0.3127, 0.3290), in 1024ths.
        let coordinates: [u16; 8] = [655, 338, 307, 614, 154, 61, 320, 337];
        let mut low: u16 = 0;
        for (index, value) in coordinates.iter().enumerate() {
            bytes[27 + index] = (value >> 2) as u8;
            low |= (value & 3) << (14 - 2 * index);
        }
        bytes[25..27].copy_from_slice(&low.to_be_bytes());
        bytes[126] = 1;
        bytes[128] = CTA_TAG;
        bytes[129] = 3;
        bytes[130] = (4 + data.len()) as u8;
        bytes[132..132 + data.len()].copy_from_slice(data);
        for block in bytes.as_chunks_mut::<BASE_BLOCK>().0 {
            let sum = block[..127].iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
            block[127] = 0_u8.wrapping_sub(sum);
        }
        bytes
    }

    #[test]
    fn an_hdr_monitor_reports_pq_its_luminances_bt2020_and_its_primaries() {
        // HDR static metadata: SDR and PQ, static metadata type 1, max code 115, frame-average 90, min 50. Then the
        // colorimetry block with BT.2020 RGB.
        let bytes = with_extension(&[0xE6, 6, 0x05, 0x01, 115, 90, 50, 0xE3, 5, 0x80, 0x00]);
        let edid = Edid::parse(&bytes).expect("a valid EDID");
        assert_eq!(
            edid.hdr,
            Some(HdrStatic {
                pq: true,
                hlg: false,
                // 50 * 2^(115 / 32) = 603.67; 50 * 2^(90 / 32) = 351.25; 603.67 * (50 / 255)^2 / 100 = 0.23209.
                max_luminance: Some(604),
                max_frame_average: Some(351),
                min_luminance: Some(2321),
                bt2020_rgb: true,
            })
        );
        assert_eq!(
            edid.chromaticity,
            Some(Chromaticity {
                red: (655, 338),
                green: (307, 614),
                blue: (154, 61),
                white: (320, 337),
            })
        );
    }

    #[test]
    fn a_monitor_without_the_hdr_block_or_with_a_corrupt_extension_reports_no_hdr() {
        // A colorimetry block alone says nothing of HDR.
        let colorimetry = Edid::parse(&with_extension(&[0xE3, 5, 0x80, 0x00])).expect("a valid EDID");
        assert_eq!(colorimetry.hdr, None);
        // The block without its optional luminances is still HDR, with nothing known of them.
        let short = Edid::parse(&with_extension(&[0xE3, 6, 0x0C, 0x01]))
            .expect("a valid EDID")
            .hdr
            .expect("an HDR block");
        assert!(short.pq && short.hlg && !short.bt2020_rgb);
        assert_eq!((short.max_luminance, short.min_luminance), (None, None));
        let mut corrupt = with_extension(&[0xE6, 6, 0x05, 0x01, 115, 90, 50]);
        corrupt[200] ^= 0xFF;
        assert_eq!(
            Edid::parse(&corrupt).expect("the base block is still valid").hdr,
            None,
            "an extension whose checksum fails is not read"
        );
        // A base block alone (the extension count says one, but none was read) has no HDR either.
        assert_eq!(Edid::parse(&corrupt[..128]).expect("a valid base block").hdr, None);
    }
}
