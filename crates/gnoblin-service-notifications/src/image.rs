//! `image-data`: raw pixels an application sends, as the PNG a plugin is handed.

use crate::hints::MAX_IMAGE;

/// The fields of the `(iiibiiay)` an `image-data` hint carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raw {
    pub width: i32,
    pub height: i32,
    /// Bytes from the start of one row to the start of the next.
    pub rowstride: i32,
    pub alpha: bool,
    pub bits: i32,
    pub channels: i32,
    pub data: Vec<u8>,
}

/// The PNG of `raw`, or none when the pixels do not say what the specification asks: 8 bits, three channels or four with alpha, rows
/// that fit the data, and an image no larger than [`MAX_IMAGE`] raw.
pub fn png(raw: &Raw) -> Option<Vec<u8>> {
    let channels = usize::try_from(raw.channels).ok()?;
    let expected = if raw.alpha { 4 } else { 3 };
    if raw.bits != 8 || channels != expected {
        return None;
    }
    let (width, height) = (u32::try_from(raw.width).ok()?, u32::try_from(raw.height).ok()?);
    let (columns, rows) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let stride = usize::try_from(raw.rowstride).ok()?;
    let row = columns.checked_mul(channels)?;
    if width == 0 || height == 0 || stride < row || row.checked_mul(rows)? > MAX_IMAGE {
        return None;
    }
    let needed = stride.checked_mul(rows - 1)?.checked_add(row)?;
    if raw.data.len() < needed {
        return None;
    }
    let mut packed = Vec::with_capacity(row * rows);
    for line in 0..rows {
        let start = line * stride;
        packed.extend_from_slice(&raw.data[start..start + row]);
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(if raw.alpha {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&packed).ok()?;
    writer.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(width: i32, height: i32, rowstride: i32, alpha: bool, data: Vec<u8>) -> Raw {
        Raw {
            width,
            height,
            rowstride,
            alpha,
            bits: 8,
            channels: if alpha { 4 } else { 3 },
            data,
        }
    }

    fn decoded(bytes: &[u8]) -> (png::OutputInfo, Vec<u8>) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .expect("a PNG");
        let mut pixels = vec![0; reader.output_buffer_size().expect("a size")];
        let info = reader.next_frame(&mut pixels).expect("a frame");
        pixels.truncate(info.buffer_size());
        (info, pixels)
    }

    #[test]
    fn rgba_pixels_round_trip() {
        let data: Vec<u8> = (0..16).collect();
        let bytes = png(&raw(2, 2, 8, true, data.clone())).expect("a PNG");
        let (info, pixels) = decoded(&bytes);
        assert_eq!((info.width, info.height, info.color_type), (2, 2, png::ColorType::Rgba));
        assert_eq!(pixels, data);
    }

    #[test]
    fn padding_at_the_end_of_a_row_is_dropped() {
        // Two RGB pixels a row, then 2 bytes of padding: rowstride 8.
        let data = vec![1, 2, 3, 4, 5, 6, 0xee, 0xee, 7, 8, 9, 10, 11, 12];
        let bytes = png(&raw(2, 2, 8, false, data)).expect("a PNG");
        let (info, pixels) = decoded(&bytes);
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(pixels, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn pixels_that_do_not_say_what_the_specification_asks_are_no_image() {
        assert!(png(&raw(2, 2, 8, true, vec![0; 15])).is_none(), "short data");
        assert!(
            png(&raw(2, 2, 4, true, vec![0; 16])).is_none(),
            "a stride shorter than a row"
        );
        assert!(png(&raw(0, 2, 0, true, Vec::new())).is_none(), "no width");
        assert!(png(&raw(-1, 2, 8, true, vec![0; 16])).is_none(), "a negative width");
        let mut sixteen = raw(1, 1, 4, true, vec![0; 4]);
        sixteen.bits = 16;
        assert!(png(&sixteen).is_none(), "not 8 bits");
        let mut odd = raw(1, 1, 4, true, vec![0; 4]);
        odd.channels = 3;
        assert!(png(&odd).is_none(), "channels that disagree with alpha");
        let huge = raw(i32::MAX, i32::MAX, i32::MAX, true, Vec::new());
        assert!(
            png(&huge).is_none(),
            "an image past the bound is refused before anything is allocated"
        );
    }
}
