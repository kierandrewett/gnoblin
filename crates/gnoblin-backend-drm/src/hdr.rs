//! Driving a connector in HDR10: the levels an output is driven at, the `HDR_OUTPUT_METADATA` blob, and the connector
//! properties that say so to the monitor.
//!
//! An HDR output scans out its HDR10 signal (SMPTE ST 2084, PQ, over BT.2020 primaries) in a ten-bit buffer
//! (`XRGB2101010` for Vulkan, `ARGB2101010` for GLES, [`crate::scanout`]). The monitor is told what it receives by three
//! connector properties, set in one atomic commit with `ALLOW_MODESET` (`crate::gpu::Gpu::commit_hdr`):
//!
//! | Property              | HDR10                                   | SDR                                |
//! | --------------------- | --------------------------------------- | ---------------------------------- |
//! | `HDR_OUTPUT_METADATA` | the blob [`metadata`] packs (PQ, type 1)  | 0, no blob                         |
//! | `Colorspace`          | `BT2020_RGB`                            | `Default`                          |
//! | `max bpc`             | 10                                      | what the connector had before HDR  |
//!
//! Everything here is pure, so the levels, the blob's bytes and the property values are tested on a fake HDR EDID
//! without a device.
//!
//! # Failure modes first
//!
//! Each refusal is a fixed sentence the backend reports as `BackendError::Hdr`, so a person reads why the output
//! stays SDR; nothing is committed:
//!
//! 1. **The monitor cannot show HDR10.** No EDID, no HDR static metadata block, or a block without PQ:
//!    `a_monitor_without_pq_or_without_the_block_is_refused`.
//! 2. **The connector cannot say it.** No `HDR_OUTPUT_METADATA`, no `BT2020_RGB` in `Colorspace`, or a `max bpc` that
//!    stops below ten: `a_connector_missing_a_property_is_refused_by_name`.
//! 3. **The monitor does not say how bright it is.** The block's luminances are optional: the output is driven at
//!    [`DEFAULT_PEAK`] and [`DEFAULT_MIN`], and the blob says so:
//!    `a_monitor_that_names_no_luminance_is_driven_at_the_defaults`.

use gnoblin_output::Edid;
use gnoblin_render_frame::colour::HdrLevels;

/// The peak luminance, cd/m², of a monitor whose EDID names none.
pub(crate) const DEFAULT_PEAK: u32 = 1000;

/// The minimum luminance, in 10000ths of a cd/m², of a monitor whose EDID names none: 0.05 cd/m².
pub(crate) const DEFAULT_MIN: u32 = 500;

/// The size of `struct hdr_output_metadata` (`include/uapi/drm/drm_mode.h`), which the kernel checks the blob against.
pub(crate) const METADATA_BYTES: usize = 32;

/// `HDMI_STATIC_METADATA_TYPE1`, the only metadata type the kernel takes.
const STATIC_METADATA_TYPE1: u8 = 0;

/// `HDMI_EOTF_SMPTE_ST2084`: the signal is PQ.
const EOTF_PQ: u8 = 2;

/// The name of the connector property that carries the metadata blob.
pub(crate) const METADATA_PROPERTY: &str = "HDR_OUTPUT_METADATA";

/// The name of the connector property that says which colour space the signal is in.
pub(crate) const COLORSPACE_PROPERTY: &str = "Colorspace";

/// The name of the connector property that caps the bits per channel on the link.
pub(crate) const MAX_BPC_PROPERTY: &str = "max bpc";

/// The `Colorspace` entry of an HDR10 signal.
const BT2020_RGB: &str = "BT2020_RGB";

/// The `Colorspace` entry of an SDR signal: whatever the driver sends by default.
const DEFAULT_COLORSPACE: &str = "Default";

/// The bits per channel an HDR10 signal is sent at.
const HDR_BPC: u64 = 10;

/// BT.2020's primaries and D65 white, `(x, y)` in 0.00002 units: what the blob names for a monitor whose EDID gives no
/// chromaticity.
const BT2020: [(u16, u16); 4] = [(35400, 14600), (8500, 39850), (6550, 2300), (15635, 16450)];

/// Why the output stays SDR: the monitor reports no EDID.
pub(crate) const NO_EDID: &str = "the monitor reports no EDID, so nothing says it takes HDR10";
/// Why the output stays SDR: the EDID has no HDR static metadata block.
pub(crate) const NO_HDR_BLOCK: &str = "the monitor's EDID has no HDR static metadata block";
/// Why the output stays SDR: the monitor's block lists no PQ.
pub(crate) const NO_PQ: &str = "the monitor does not take the PQ (SMPTE ST 2084) signal HDR10 is";
/// Why the output stays SDR: SDR white of zero.
pub(crate) const NO_WHITE: &str = "SDR white must be above 0 cd/m²";
/// Why the output stays SDR: the device is driven through the legacy KMS interface.
pub(crate) const LEGACY: &str = "the GPU is driven without atomic modesetting, which HDR needs";
/// Why the output stays SDR: the connector has no metadata property.
pub(crate) const NO_METADATA: &str = "the connector has no HDR_OUTPUT_METADATA property";
/// Why the output stays SDR: the connector cannot name BT.2020.
pub(crate) const NO_BT2020: &str = "the connector's Colorspace property has no BT2020_RGB entry";
/// Why the output stays SDR: the link cannot carry ten bits.
pub(crate) const NO_TEN_BPC: &str = "the connector's max bpc property does not reach 10";
/// Why the output stays SDR: the properties could not be read.
pub(crate) const UNREADABLE: &str = "the connector's properties could not be read";
/// Why the output stays SDR: no ten-bit buffer can be scanned out.
pub(crate) const NO_TEN_BIT_BUFFER: &str = "the plane scans out no ten-bit buffer (XRGB2101010 for Vulkan, ARGB2101010 for GLES) the renderer writes on the GPU";
/// Why the output stays SDR: the output does not exist on the GPU.
pub(crate) const NO_CONNECTOR: &str = "the GPU has no connector for the output";

/// The levels an output whose monitor reported `edid` is driven at in HDR10, SDR white shown at `sdr_white` cd/m².
///
/// # Errors
///
/// The fixed sentence that says why the monitor cannot show HDR10: [`NO_EDID`], [`NO_HDR_BLOCK`], [`NO_PQ`], or
/// [`NO_WHITE`] for an SDR white of zero.
pub(crate) fn levels(edid: Option<&Edid>, sdr_white: u32) -> Result<HdrLevels, &'static str> {
    let block = edid.ok_or(NO_EDID)?.hdr.ok_or(NO_HDR_BLOCK)?;
    if !block.pq {
        return Err(NO_PQ);
    }
    if sdr_white == 0 {
        return Err(NO_WHITE);
    }
    Ok(HdrLevels {
        sdr_white,
        min: block.min_luminance.unwrap_or(DEFAULT_MIN),
        peak: block.max_luminance.filter(|peak| *peak > 0).unwrap_or(DEFAULT_PEAK),
    })
}

/// The `hdr_output_metadata` blob of an output driven at `levels` by a monitor that reported `edid`: type 1 static
/// metadata, PQ, the panel's primaries and white (BT.2020 and D65 when it gives none), its peak and minimum as the
/// mastering display's, its peak as the brightest pixel (MaxCLL) and its frame-average maximum (or its peak) as the
/// brightest frame (MaxFALL). The desktop is tone-mapped into the panel's range, so the panel's own range is what the
/// content was mastered on.
///
/// The layout is the kernel's on a little-endian machine: a `u32` type, then `hdr_metadata_infoframe` (two bytes, then
/// twelve `u16`), padded to [`METADATA_BYTES`].
pub(crate) fn metadata(edid: Option<&Edid>, levels: HdrLevels) -> [u8; METADATA_BYTES] {
    let points = edid.and_then(|edid| edid.chromaticity).map_or(BT2020, |found| {
        // 1024ths to 0.00002 units: times 50000 / 1024.
        let unit = |coordinate: u16| u16::try_from((u32::from(coordinate) * 50_000 + 512) / 1024).unwrap_or(u16::MAX);
        [found.red, found.green, found.blue, found.white].map(|(x, y)| (unit(x), unit(y)))
    });
    let short = |value: u32| u16::try_from(value).unwrap_or(u16::MAX);
    let frame_average = edid
        .and_then(|edid| edid.hdr)
        .and_then(|block| block.max_frame_average)
        .filter(|average| *average > 0)
        .map_or(levels.peak, |average| average.min(levels.peak));
    let mut words: Vec<u16> = points.iter().flat_map(|(x, y)| [*x, *y]).collect();
    words.extend([
        short(levels.peak),
        short(levels.min),
        short(levels.peak),
        short(frame_average),
    ]);
    let mut bytes = [0_u8; METADATA_BYTES];
    bytes[..4].copy_from_slice(&u32::from(STATIC_METADATA_TYPE1).to_le_bytes());
    bytes[4] = EOTF_PQ;
    bytes[5] = STATIC_METADATA_TYPE1;
    for (index, word) in words.iter().enumerate() {
        bytes[6 + 2 * index..8 + 2 * index].copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

/// What a connector offers of the three HDR properties, with their handles `P` and the values they hold now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConnectorProperties<P> {
    /// `HDR_OUTPUT_METADATA` and the blob it holds (0 for none).
    pub(crate) metadata: Option<(P, u64)>,
    /// `Colorspace` and its entries, each name with its value.
    pub(crate) colorspace: Option<(P, Vec<(String, u64)>)>,
    /// `max bpc`, the value it holds and the largest it takes.
    pub(crate) max_bpc: Option<(P, u64, u64)>,
}

impl<P> Default for ConnectorProperties<P> {
    fn default() -> Self {
        Self {
            metadata: None,
            colorspace: None,
            max_bpc: None,
        }
    }
}

impl<P: Copy> ConnectorProperties<P> {
    /// Whether the connector can be driven in HDR10.
    ///
    /// # Errors
    ///
    /// [`NO_METADATA`], [`NO_BT2020`] or [`NO_TEN_BPC`], for the first property it lacks.
    pub(crate) fn support(&self) -> Result<(), &'static str> {
        self.metadata.ok_or(NO_METADATA)?;
        self.entry(BT2020_RGB).ok_or(NO_BT2020)?;
        match self.max_bpc {
            Some((_, _, max)) if max >= HDR_BPC => Ok(()),
            _ => Err(NO_TEN_BPC),
        }
    }

    /// Whether the connector holds a metadata blob now: a session before this one left it in HDR.
    pub(crate) fn holds_metadata(&self) -> bool {
        self.metadata.is_some_and(|(_, blob)| blob != 0)
    }

    /// The value `max bpc` holds now, if the connector has it.
    pub(crate) fn bpc(&self) -> Option<u64> {
        self.max_bpc.map(|(_, now, _)| now)
    }

    /// The property values one commit sets for `wanted`.
    ///
    /// For HDR10 the connector must have all three ([`ConnectorProperties::support`]). For SDR each one it has is put
    /// back: no blob, the `Default` colour space, and `max bpc` at `restore_bpc` when that is known (the value it held
    /// before HDR).
    ///
    /// # Errors
    ///
    /// For HDR10, the refusal of [`ConnectorProperties::support`].
    pub(crate) fn values(&self, wanted: Wanted) -> Result<Vec<(P, u64)>, &'static str> {
        match wanted {
            Wanted::Hdr { blob } => {
                self.support()?;
                let mut values = Vec::with_capacity(3);
                values.extend(self.metadata.map(|(property, _)| (property, blob)));
                values.extend(self.colorspace_value(BT2020_RGB));
                values.extend(self.max_bpc.map(|(property, _, _)| (property, HDR_BPC)));
                Ok(values)
            }
            Wanted::Sdr { restore_bpc } => {
                let mut values = Vec::with_capacity(3);
                values.extend(self.metadata.map(|(property, _)| (property, 0)));
                values.extend(self.colorspace_value(DEFAULT_COLORSPACE));
                if let (Some((property, _, max)), Some(bpc)) = (self.max_bpc, restore_bpc) {
                    values.push((property, bpc.min(max)));
                }
                Ok(values)
            }
        }
    }

    /// The value of the `Colorspace` entry `name`.
    fn entry(&self, name: &str) -> Option<u64> {
        let (_, entries) = self.colorspace.as_ref()?;
        entries.iter().find(|(entry, _)| entry == name).map(|(_, value)| *value)
    }

    /// `Colorspace` set to its entry `name`, when the connector has both.
    fn colorspace_value(&self, name: &str) -> Option<(P, u64)> {
        let (property, _) = self.colorspace.as_ref()?;
        Some((*property, self.entry(name)?))
    }
}

/// What a connector commit asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// HDR10, with the metadata blob the kernel made from [`metadata`].
    Hdr {
        /// The blob's id.
        blob: u64,
    },
    /// SDR, with `max bpc` put back to `restore_bpc` when that is known.
    Sdr {
        /// What `max bpc` held before the connector was driven in HDR10.
        restore_bpc: Option<u64>,
    },
}

#[cfg(test)]
mod tests {
    use gnoblin_output::{Chromaticity, HdrStatic};

    use super::*;

    /// A monitor that reports PQ, 604 cd/m² peak, 351 frame-average, 0.2321 cd/m² black, BT.2020 RGB, and the sRGB
    /// primaries of its panel.
    fn hdr_monitor() -> Edid {
        Edid {
            chromaticity: Some(Chromaticity {
                red: (655, 338),
                green: (307, 614),
                blue: (154, 61),
                white: (320, 337),
            }),
            hdr: Some(HdrStatic {
                pq: true,
                hlg: false,
                max_luminance: Some(604),
                max_frame_average: Some(351),
                min_luminance: Some(2321),
                bt2020_rgb: true,
            }),
            ..Edid::default()
        }
    }

    fn word(bytes: &[u8; METADATA_BYTES], at: usize) -> u16 {
        u16::from_le_bytes([bytes[at], bytes[at + 1]])
    }

    #[test]
    fn an_hdr_monitor_is_driven_at_the_levels_its_edid_names() {
        assert_eq!(
            levels(Some(&hdr_monitor()), 203),
            Ok(HdrLevels {
                sdr_white: 203,
                min: 2321,
                peak: 604,
            })
        );
    }

    #[test]
    fn a_monitor_without_pq_or_without_the_block_is_refused() {
        assert_eq!(levels(None, 203), Err(NO_EDID));
        assert_eq!(levels(Some(&Edid::default()), 203), Err(NO_HDR_BLOCK));
        let mut hlg_only = hdr_monitor();
        hlg_only.hdr = hlg_only.hdr.map(|block| HdrStatic {
            pq: false,
            hlg: true,
            ..block
        });
        assert_eq!(levels(Some(&hlg_only), 203), Err(NO_PQ));
        assert_eq!(levels(Some(&hdr_monitor()), 0), Err(NO_WHITE));
    }

    #[test]
    fn a_monitor_that_names_no_luminance_is_driven_at_the_defaults() {
        let mut quiet = hdr_monitor();
        quiet.hdr = quiet.hdr.map(|block| HdrStatic {
            max_luminance: None,
            max_frame_average: None,
            min_luminance: None,
            ..block
        });
        quiet.chromaticity = None;
        let levels = levels(Some(&quiet), 203).expect("PQ is enough");
        assert_eq!((levels.peak, levels.min), (DEFAULT_PEAK, DEFAULT_MIN));
        let blob = metadata(Some(&quiet), levels);
        assert_eq!(
            (6..22).step_by(2).map(|at| word(&blob, at)).collect::<Vec<_>>(),
            BT2020.iter().flat_map(|(x, y)| [*x, *y]).collect::<Vec<_>>(),
            "no chromaticity: the blob names BT.2020 and D65"
        );
        assert_eq!(
            [word(&blob, 22), word(&blob, 24), word(&blob, 26), word(&blob, 28)],
            [1000, 500, 1000, 1000],
            "the default peak is the brightest pixel and the brightest frame"
        );
    }

    #[test]
    fn the_metadata_blob_is_the_kernels_struct_for_pq_with_the_panels_primaries_and_levels() {
        let levels = levels(Some(&hdr_monitor()), 203).expect("an HDR monitor");
        let blob = metadata(Some(&hdr_monitor()), levels);
        assert_eq!(blob.len(), 32, "sizeof(struct hdr_output_metadata)");
        assert_eq!(&blob[..4], &[0, 0, 0, 0], "metadata_type: static type 1");
        assert_eq!(
            (blob[4], blob[5]),
            (2, 0),
            "eotf SMPTE ST 2084, then the infoframe's type 1"
        );
        // 655/1024 = 0.6396 -> 31982; 338/1024 = 0.3301 -> 16504; and so on, rounded to the nearest 0.00002.
        assert_eq!(
            (6..22).step_by(2).map(|at| word(&blob, at)).collect::<Vec<_>>(),
            [31982, 16504, 14990, 29980, 7520, 2979, 15625, 16455],
            "red, green, blue, then white"
        );
        assert_eq!(
            [word(&blob, 22), word(&blob, 24), word(&blob, 26), word(&blob, 28)],
            [604, 2321, 604, 351],
            "mastering max (cd/m²), mastering min (0.0001 cd/m²), MaxCLL, MaxFALL"
        );
        assert_eq!(&blob[30..], &[0, 0], "padding");
    }

    fn offering(bt2020: bool, max_bpc: u64) -> ConnectorProperties<u32> {
        let mut entries = vec![("Default".to_owned(), 0), ("BT709_YCC".to_owned(), 1)];
        if bt2020 {
            entries.push(("BT2020_RGB".to_owned(), 9));
        }
        ConnectorProperties {
            metadata: Some((70, 0)),
            colorspace: Some((71, entries)),
            max_bpc: Some((72, 8, max_bpc)),
        }
    }

    #[test]
    fn hdr_sets_the_blob_bt2020_and_ten_bits_in_one_commit_and_sdr_puts_each_back() {
        let connector = offering(true, 16);
        assert_eq!(connector.support(), Ok(()));
        assert_eq!(
            connector.values(Wanted::Hdr { blob: 55 }),
            Ok(vec![(70, 55), (71, 9), (72, 10)])
        );
        assert_eq!(
            connector.values(Wanted::Sdr { restore_bpc: Some(8) }),
            Ok(vec![(70, 0), (71, 0), (72, 8)]),
            "no blob, the default colour space, and the bits it had"
        );
        assert_eq!(
            connector.values(Wanted::Sdr { restore_bpc: None }),
            Ok(vec![(70, 0), (71, 0)]),
            "max bpc is left alone when nothing says what it was"
        );
        assert!(!connector.holds_metadata());
        let left_in_hdr = ConnectorProperties {
            metadata: Some((70, 12)),
            ..offering(true, 16)
        };
        assert!(
            left_in_hdr.holds_metadata(),
            "a blob left by an earlier session is seen"
        );
    }

    #[test]
    fn a_connector_missing_a_property_is_refused_by_name() {
        assert_eq!(ConnectorProperties::<u32>::default().support(), Err(NO_METADATA));
        assert_eq!(offering(false, 16).support(), Err(NO_BT2020));
        assert_eq!(offering(true, 8).support(), Err(NO_TEN_BPC));
        assert_eq!(offering(true, 8).values(Wanted::Hdr { blob: 55 }), Err(NO_TEN_BPC));
        assert_eq!(
            ConnectorProperties::<u32>::default().values(Wanted::Sdr { restore_bpc: Some(8) }),
            Ok(Vec::new()),
            "a connector without the properties is SDR already"
        );
    }
}
