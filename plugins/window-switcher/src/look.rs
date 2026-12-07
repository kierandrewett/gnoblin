//! The switcher's colours: a dark panel, light text, and the session's accent (`appearance { accent "blue" }`) around the
//! chosen window.

use iced_core::Color;

/// The corner radius of the panel and of the highlight, as every bundled plugin's UI rounds its corners.
pub(crate) const RADIUS: f32 = 12.0;

/// The panel's fill.
pub(crate) const PANEL: Color = Color::from_rgba8(0x1e, 0x1e, 0x2e, 0.94);
/// A title.
pub(crate) const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
/// A title that is not the chosen window's.
pub(crate) const DIM: Color = Color::from_rgb8(0x93, 0x99, 0xb2);

/// The accent when the session sets none: libadwaita's blue, the accent apps draw with then too.
const STOCK: [u8; 3] = [0x35, 0x84, 0xe4];

/// The named accents of `appearance.accent`, with the colour libadwaita draws each one in.
const NAMED: [(&str, [u8; 3]); 9] = [
    ("blue", [0x35, 0x84, 0xe4]),
    ("teal", [0x21, 0x90, 0xa4]),
    ("green", [0x3a, 0x94, 0x4a]),
    ("yellow", [0xc8, 0x88, 0x00]),
    ("orange", [0xed, 0x5b, 0x00]),
    ("red", [0xe6, 0x2d, 0x42]),
    ("pink", [0xd5, 0x61, 0x99]),
    ("purple", [0x91, 0x41, 0xac]),
    ("slate", [0x6f, 0x83, 0x96]),
];

/// The colour of the accent as `appearance.accent` reads: a name, `#rrggbb`, or empty for none (the stock blue).
pub(crate) fn accent(text: &str) -> Color {
    let [red, green, blue] = NAMED
        .iter()
        .find(|(name, _)| *name == text)
        .map(|(_, rgb)| *rgb)
        .or_else(|| hex(text))
        .unwrap_or(STOCK);
    Color::from_rgb8(red, green, blue)
}

/// `#rrggbb` as its three channels.
fn hex(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_accent_a_colour_and_none_each_give_a_colour() {
        assert_eq!(accent("green"), Color::from_rgb8(0x3a, 0x94, 0x4a));
        assert_eq!(accent("#102030"), Color::from_rgb8(0x10, 0x20, 0x30));
        assert_eq!(
            accent(""),
            Color::from_rgb8(0x35, 0x84, 0xe4),
            "no accent is the stock blue"
        );
        assert_eq!(
            accent("#12"),
            accent(""),
            "a colour that does not read is the stock blue"
        );
    }
}
