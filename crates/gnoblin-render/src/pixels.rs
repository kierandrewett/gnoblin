//! A `buffer` node's `pixels`: the picture a plugin rendered with its own UI library, as the tree holds it.
//!
//! The layout is the core ABI's (`gnoblin_core_abi::BUFFER_MAGIC` names it): a 16-byte header (the magic, the width, the
//! height, the count of damage rectangles), the damage rectangles, then premultiplied RGBA8 rows packed at `width * 4`
//! bytes. The plugin's SDK writes it (`gnoblin::host::Node::set_pixels`); the tree checks it when it is written
//! ([`decode`], so a picture that does not decode is refused `bad-value` and never reaches a frame), and the composer
//! reads it to draw.

use gnoblin_core_abi as abi;
use gnoblin_types::Rect;

/// Why a `pixels` value is not a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelsError {
    /// Shorter than its header, or it does not start with the magic.
    NotAPicture,
    /// Over `BUFFER_MAX_BYTES`.
    TooLarge,
    /// A side is 0 or over `BUFFER_MAX_SIDE`.
    BadSize,
    /// More damage rectangles than `BUFFER_MAX_DAMAGE`, or one that is empty or leaves the picture.
    BadDamage,
    /// The length is not the header, the damage and `width * height * 4` bytes of pixels.
    BadLength,
}

impl std::fmt::Display for PixelsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAPicture => "the bytes do not start with a buffer header",
            Self::TooLarge => "the picture is over the size a buffer may hold",
            Self::BadSize => "a side of the picture is 0 or over the longest a buffer may have",
            Self::BadDamage => "a damage rectangle is empty or leaves the picture, or there are too many",
            Self::BadLength => "the bytes are not as long as the header says",
        })
    }
}

impl std::error::Error for PixelsError {}

/// One decoded picture, borrowing the value's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture<'a> {
    /// The width in pixels.
    pub width: u32,
    /// The height in pixels.
    pub height: u32,
    /// What changed since the last picture, in buffer pixels; empty when the whole picture did.
    pub damage: Vec<Rect>,
    /// The premultiplied RGBA8 rows, `width * 4` bytes each.
    pub rows: &'a [u8],
}

fn word(bytes: &[u8], index: usize) -> u32 {
    let at = index * 4;
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The picture a `pixels` value holds.
///
/// # Errors
///
/// [`PixelsError`] names what is wrong with the bytes.
pub fn decode(bytes: &[u8]) -> Result<Picture<'_>, PixelsError> {
    let header = abi::BUFFER_HEADER_LEN as usize;
    if bytes.len() < header || word(bytes, 0) != abi::BUFFER_MAGIC {
        return Err(PixelsError::NotAPicture);
    }
    if bytes.len() as u64 > abi::BUFFER_MAX_BYTES {
        return Err(PixelsError::TooLarge);
    }
    let (width, height, count) = (word(bytes, 1), word(bytes, 2), word(bytes, 3));
    if !(1..=abi::BUFFER_MAX_SIDE).contains(&width) || !(1..=abi::BUFFER_MAX_SIDE).contains(&height) {
        return Err(PixelsError::BadSize);
    }
    if count > abi::BUFFER_MAX_DAMAGE {
        return Err(PixelsError::BadDamage);
    }
    let rows_at = header + count as usize * 16;
    let rows_len = width as usize * height as usize * 4;
    if bytes.len() != rows_at + rows_len {
        return Err(PixelsError::BadLength);
    }
    let mut damage = Vec::with_capacity(count as usize);
    for rect in 0..count as usize {
        let base = header / 4 + rect * 4;
        let (x, y, w, h) = (
            word(bytes, base),
            word(bytes, base + 1),
            word(bytes, base + 2),
            word(bytes, base + 3),
        );
        let inside = w > 0
            && h > 0
            && x.checked_add(w).is_some_and(|right| right <= width)
            && y.checked_add(h).is_some_and(|bottom| bottom <= height);
        if !inside {
            return Err(PixelsError::BadDamage);
        }
        // Both fit in `BUFFER_MAX_SIDE`, so in an `i32`.
        damage.push(Rect::new(x as i32, y as i32, w, h));
    }
    Ok(Picture {
        width,
        height,
        damage,
        rows: &bytes[rows_at..],
    })
}

/// What the tree echoes of a `pixels` value: its header and damage, without the rows. The rows are drawn, not read
/// back: a change batch or a snapshot that carried every picture would go past what a socket frame holds, and a mirror
/// would keep a second copy of each. Bytes that are not a picture (empty) are echoed as they are.
#[must_use]
pub fn echoed(bytes: &[u8]) -> Vec<u8> {
    match decode(bytes) {
        Ok(picture) => bytes[..bytes.len() - picture.rows.len()].to_vec(),
        Err(_) => bytes.to_vec(),
    }
}

/// The width and height a picture's header names, from the whole value or from [`echoed`]'s header and damage alone; `None`
/// for bytes that do not start with a picture's header. The size is the one thing the tree needs of the last picture once the
/// rows are gone.
#[must_use]
pub fn echoed_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let header = abi::BUFFER_HEADER_LEN as usize;
    if bytes.len() < header || word(bytes, 0) != abi::BUFFER_MAGIC {
        return None;
    }
    Some((word(bytes, 1), word(bytes, 2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value built word by word, as the SDK lays it out.
    fn value(words: &[u32], rows: &[u8]) -> Vec<u8> {
        let mut bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        bytes.extend_from_slice(rows);
        bytes
    }

    #[test]
    fn a_picture_decodes_with_its_damage() {
        let rows = [7u8; 2 * 3 * 4];
        let bytes = value(&[abi::BUFFER_MAGIC, 2, 3, 1, 1, 0, 1, 2], &rows);
        let picture = decode(&bytes).expect("decodes");
        assert_eq!((picture.width, picture.height), (2, 3));
        assert_eq!(picture.damage, vec![Rect::new(1, 0, 1, 2)]);
        assert_eq!(picture.rows, &rows);
    }

    #[test]
    fn what_is_not_a_picture_is_refused() {
        let rows = [0u8; 4];
        assert_eq!(decode(b"GBU"), Err(PixelsError::NotAPicture));
        assert_eq!(decode(&value(&[0, 1, 1, 0], &rows)), Err(PixelsError::NotAPicture));
        assert_eq!(
            decode(&value(&[abi::BUFFER_MAGIC, 0, 1, 0], &[])),
            Err(PixelsError::BadSize)
        );
        assert_eq!(
            decode(&value(&[abi::BUFFER_MAGIC, abi::BUFFER_MAX_SIDE + 1, 1, 0], &[])),
            Err(PixelsError::BadSize)
        );
        assert_eq!(
            decode(&value(&[abi::BUFFER_MAGIC, 1, 1, 0], &[0; 3])),
            Err(PixelsError::BadLength)
        );
        assert_eq!(
            decode(&value(&[abi::BUFFER_MAGIC, 1, 1, 1, 0, 0, 2, 1], &rows)),
            Err(PixelsError::BadDamage),
            "a rectangle that leaves the picture"
        );
        assert_eq!(
            decode(&value(&[abi::BUFFER_MAGIC, 1, 1, 1, 0, 0, 0, 1], &rows)),
            Err(PixelsError::BadDamage),
            "an empty rectangle"
        );
        assert_eq!(
            decode(&value(&[abi::BUFFER_MAGIC, 1, 1, abi::BUFFER_MAX_DAMAGE + 1], &rows)),
            Err(PixelsError::BadDamage)
        );
    }
}
