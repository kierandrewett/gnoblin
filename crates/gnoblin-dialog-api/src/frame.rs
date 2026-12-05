//! The picture of an open dialog, as a provider hands it to the compositor.

/// An opaque RGBA frame, row-major, eight bits per channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogFrame {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl DialogFrame {
    /// A frame of `width` by `height` pixels, every pixel `color`.
    #[must_use]
    pub fn filled(width: usize, height: usize, color: [u8; 4]) -> Self {
        let rgba = color.iter().copied().cycle().take(width * height * 4).collect();
        Self { width, height, rgba }
    }

    /// A frame of `width` by `height` pixels from raw bytes, row-major, four per pixel. `None` when the bytes are not
    /// exactly that many.
    #[must_use]
    pub fn from_rgba(width: usize, height: usize, rgba: Vec<u8>) -> Option<Self> {
        (width.checked_mul(height)?.checked_mul(4)? == rgba.len()).then_some(Self { width, height, rgba })
    }

    /// The width in pixels.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// The height in pixels.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// The raw bytes, row-major, four per pixel.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.rgba
    }

    /// One pixel. Coordinates outside the frame are a caller bug and panic.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let index = (y * self.width + x) * 4;
        [
            self.rgba[index],
            self.rgba[index + 1],
            self.rgba[index + 2],
            self.rgba[index + 3],
        ]
    }

    /// Writes one pixel. Coordinates outside the frame are a caller bug and panic.
    pub fn put(&mut self, x: usize, y: usize, color: [u8; 4]) {
        let index = (y * self.width + x) * 4;
        self.rgba[index..index + 4].copy_from_slice(&color);
    }
}

#[cfg(test)]
mod tests {
    use super::DialogFrame;

    #[test]
    fn a_frame_is_its_size_and_its_rows() {
        let mut frame = DialogFrame::filled(2, 1, [1, 2, 3, 4]);
        frame.put(1, 0, [9, 9, 9, 9]);
        assert_eq!((frame.width(), frame.height()), (2, 1));
        assert_eq!(frame.bytes(), &[1, 2, 3, 4, 9, 9, 9, 9]);
        assert_eq!(frame.pixel(1, 0), [9, 9, 9, 9]);
        assert_eq!(DialogFrame::from_rgba(2, 1, vec![0; 7]), None);
        assert_eq!(
            DialogFrame::from_rgba(1, 1, vec![5; 4]),
            Some(DialogFrame::filled(1, 1, [5; 4]))
        );
    }
}
