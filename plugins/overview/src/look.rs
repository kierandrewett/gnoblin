//! The overview's colours: a dark backdrop, a card for each workspace, light names, and the session's accent
//! (`appearance { accent "blue" }`) around the workspace the output shows.

use iced_core::Color;

/// The corner radius of a card, as every bundled plugin's UI rounds its corners.
pub(crate) const RADIUS: f32 = 12.0;

/// The backdrop over the whole output: opaque, so the windows in their own places do not show through.
pub(crate) const BACKDROP: Color = Color::from_rgb8(0x11, 0x11, 0x1b);
/// A workspace's card.
pub(crate) const CARD: Color = Color::from_rgb8(0x31, 0x32, 0x44);
/// The name of the workspace the output shows.
pub(crate) const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
/// The name of another workspace.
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
        assert_eq!(accent("purple"), Color::from_rgb8(0x91, 0x41, 0xac));
        assert_eq!(accent("#a0b0c0"), Color::from_rgb8(0xa0, 0xb0, 0xc0));
        assert_eq!(
            accent(""),
            Color::from_rgb8(0x35, 0x84, 0xe4),
            "no accent is the stock blue"
        );
    }
}
