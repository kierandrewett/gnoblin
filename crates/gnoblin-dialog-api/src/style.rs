//! The look a dialog may be given, and the limits that keep it safe.
//!
//! A user, a config file or a script can ask for a corner radius, an accent colour, a font size and family, a scale
//! and a button layout (`dialogs.style`). Dialogs are drawn where only the compositor composites, so a restyle must never
//! turn one into a disguise: a request is **clamped**, not trusted.
//!
//! - Text and its background keep at least [`MIN_TEXT_CONTRAST`]; the accent keeps at least
//!   [`MIN_CONTROL_CONTRAST`] against the dialog, and the text on it keeps [`MIN_TEXT_CONTRAST`]. The provider moves an
//!   accent that fails toward white or black until it passes, and draws the label on it black or white, whichever reads
//!   better.
//! - A button is at least [`BUTTON_MIN_WIDTH`] by [`BUTTON_MIN_HEIGHT`] pixels, grows with the font, and Deny is
//!   never smaller than Allow: both take the width of the wider label.
//! - Font size is [`FONT_SIZE_MIN`] to [`FONT_SIZE_MAX`], the scale [`SCALE_MIN`] to [`SCALE_MAX`] (a dialog is never
//!   drawn smaller than stock), the radius at most [`RADIUS_MAX`].
//! - What no style reaches: the 500 ms arm delay (the consent model's), the requester's name, the lock icon, Deny
//!   first and holding the initial focus. There is no field for any of them, so there is nothing to clamp.
//!
//! [`StyleRequest`] is what a caller asks for and [`StyleRequest::clamp`] is the only way to a [`DialogStyle`], so a
//! dialog never sees an unclamped value.

/// The least contrast ratio between text and the colour behind it (WCAG AA for body text).
pub const MIN_TEXT_CONTRAST: f64 = 4.5;
/// The least contrast ratio between a control and the dialog it sits on (WCAG AA for components).
pub const MIN_CONTROL_CONTRAST: f64 = 3.0;
/// The largest corner radius, in points.
pub const RADIUS_MAX: u8 = 24;
/// The smallest font size, in points.
pub const FONT_SIZE_MIN: u8 = 12;
/// The largest font size, in points.
pub const FONT_SIZE_MAX: u8 = 32;
/// The smallest scale: a dialog is never drawn smaller than stock.
pub const SCALE_MIN: f64 = 1.0;
/// The largest scale.
pub const SCALE_MAX: f64 = 3.0;
/// The narrowest a Deny or Allow button is drawn, in points.
pub const BUTTON_MIN_WIDTH: f32 = 88.0;
/// The shortest a Deny or Allow button is drawn, in points.
pub const BUTTON_MIN_HEIGHT: f32 = 32.0;

/// The light or dark look a dialog is drawn with. The compositor maps its `appearance.color-scheme` onto this:
/// `prefer-light` is [`DialogScheme::Light`], and the default and `prefer-dark` are [`DialogScheme::Dark`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogScheme {
    /// The dark look.
    #[default]
    Dark,
    /// The light look.
    Light,
}

/// How the two decision buttons sit. Deny is first in every layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonLayout {
    /// Side by side at the start of the row. Today's look.
    #[default]
    Start,
    /// Side by side at the end of the row.
    End,
    /// Side by side, each taking half the row.
    Stretch,
    /// One above the other, each the full width of the row.
    Stacked,
}

impl ButtonLayout {
    /// The layout a config spelling names: `start`, `end`, `stretch` or `stacked`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "start" => Some(Self::Start),
            "end" => Some(Self::End),
            "stretch" => Some(Self::Stretch),
            "stacked" => Some(Self::Stacked),
            _ => None,
        }
    }

    /// The config spelling of the layout.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
            Self::Stretch => "stretch",
            Self::Stacked => "stacked",
        }
    }
}

/// What a caller asks for. Nothing here is trusted: [`StyleRequest::clamp`] decides what is drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleRequest {
    /// The corner radius in points.
    pub radius: Option<i64>,
    /// The accent colour, red green blue.
    pub accent: Option<[u8; 3]>,
    /// The font family name. `monospace`, `mono` and `monospaced` ask for the monospace face; any other name is the
    /// proportional face, because the dialogs draw with the fonts they embed and look up no system font.
    pub font_family: Option<String>,
    /// The font size in points.
    pub font_size: Option<i64>,
    /// The scale factor.
    pub scale: Option<f64>,
    /// How the decision buttons sit.
    pub button_layout: Option<ButtonLayout>,
}

impl StyleRequest {
    /// The style that is safe to draw: every number inside its range, an unset value left at stock.
    ///
    /// A scale that is not a number is the stock scale, not the smallest or the largest, so a document that
    /// cannot say what it wants gets no surprise.
    #[must_use]
    pub fn clamp(&self) -> DialogStyle {
        let scale = match self.scale {
            Some(scale) if scale.is_finite() => scale.clamp(SCALE_MIN, SCALE_MAX),
            _ => 1.0,
        };
        DialogStyle {
            radius: self.radius.map(|radius| clamp_u8(radius, 0, RADIUS_MAX)),
            accent: self.accent,
            font_size: self.font_size.map(|size| clamp_u8(size, FONT_SIZE_MIN, FONT_SIZE_MAX)),
            monospace: self.font_family.as_deref().is_some_and(is_monospace_name),
            scale_permille: scale_to_permille(scale),
            button_layout: self.button_layout.unwrap_or_default(),
        }
    }

    /// One sentence for each value [`clamp`](Self::clamp) moved, so a log can say why a dialog does not look as it was
    /// asked to. An accent is not listed: its correction depends on the dialog colour it is drawn on, which only the
    /// provider knows.
    #[must_use]
    pub fn adjustments(&self) -> Vec<String> {
        let style = self.clamp();
        let mut moved = Vec::new();
        if let (Some(asked), Some(drawn)) = (self.radius, style.radius())
            && asked != i64::from(drawn)
        {
            moved.push(format!("radius {asked} is drawn as {drawn} (at most {RADIUS_MAX})"));
        }
        if let (Some(asked), Some(drawn)) = (self.font_size, style.font_size())
            && asked != i64::from(drawn)
        {
            moved.push(format!(
                "font size {asked} is drawn as {drawn} ({FONT_SIZE_MIN} to {FONT_SIZE_MAX})"
            ));
        }
        if let Some(asked) = self.scale
            && (!asked.is_finite() || (asked - f64::from(style.scale())).abs() > 1e-6)
        {
            moved.push(format!(
                "scale {asked} is drawn as {} ({SCALE_MIN} to {SCALE_MAX})",
                style.scale()
            ));
        }
        moved
    }
}

fn clamp_u8(value: i64, low: u8, high: u8) -> u8 {
    u8::try_from(value.clamp(i64::from(low), i64::from(high))).unwrap_or(low)
}

fn scale_to_permille(scale: f64) -> u16 {
    // `scale` is inside 1.0..=3.0, so the product is inside 1000..=3000 and the cast cannot truncate.
    (scale * 1000.0).round() as u16
}

fn is_monospace_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "monospace" | "mono" | "monospaced"
    )
}

/// A clamped style. Only [`StyleRequest::clamp`] and [`DialogStyle::default`] make one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogStyle {
    radius: Option<u8>,
    accent: Option<[u8; 3]>,
    font_size: Option<u8>,
    monospace: bool,
    scale_permille: u16,
    button_layout: ButtonLayout,
}

impl Default for DialogStyle {
    /// The stock look: nothing restyled, scale 1, buttons at the start of the row.
    fn default() -> Self {
        Self {
            radius: None,
            accent: None,
            font_size: None,
            monospace: false,
            scale_permille: 1000,
            button_layout: ButtonLayout::Start,
        }
    }
}

impl DialogStyle {
    /// The length of [`to_bytes`](Self::to_bytes).
    pub const WIRE_LEN: usize = 12;

    /// The style as twelve bytes, the form it crosses the provider ABI in: a presence flag and value for the radius, the
    /// accent (three bytes) and the font size, the monospace flag, the scale in thousandths (little-endian) and the layout.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; Self::WIRE_LEN] {
        let [red, green, blue] = self.accent.unwrap_or_default();
        let scale = self.scale_permille.to_le_bytes();
        [
            u8::from(self.radius.is_some()),
            self.radius.unwrap_or(0),
            u8::from(self.accent.is_some()),
            red,
            green,
            blue,
            u8::from(self.font_size.is_some()),
            self.font_size.unwrap_or(0),
            u8::from(self.monospace),
            scale[0],
            scale[1],
            match self.button_layout {
                ButtonLayout::Start => 0,
                ButtonLayout::End => 1,
                ButtonLayout::Stretch => 2,
                ButtonLayout::Stacked => 3,
            },
        ]
    }

    /// The style [`to_bytes`](Self::to_bytes) wrote, clamped again as any style is, so bytes from outside this process can
    /// ask for nothing a document could not. `None` when the bytes are not twelve or name a layout that does not exist.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<DialogStyle> {
        let bytes: &[u8; Self::WIRE_LEN] = bytes.try_into().ok()?;
        let layout = match bytes[11] {
            0 => ButtonLayout::Start,
            1 => ButtonLayout::End,
            2 => ButtonLayout::Stretch,
            3 => ButtonLayout::Stacked,
            _ => return None,
        };
        Some(
            StyleRequest {
                radius: (bytes[0] != 0).then_some(i64::from(bytes[1])),
                accent: (bytes[2] != 0).then_some([bytes[3], bytes[4], bytes[5]]),
                font_family: (bytes[8] != 0).then(|| "monospace".to_owned()),
                font_size: (bytes[6] != 0).then_some(i64::from(bytes[7])),
                scale: Some(f64::from(u16::from_le_bytes([bytes[9], bytes[10]])) / 1000.0),
                button_layout: Some(layout),
            }
            .clamp(),
        )
    }

    /// The corner radius in points, when restyled.
    #[must_use]
    pub const fn radius(&self) -> Option<u8> {
        self.radius
    }

    /// The requested accent, before it is corrected against the dialog's background.
    #[must_use]
    pub const fn accent(&self) -> Option<[u8; 3]> {
        self.accent
    }

    /// The font size in points, when restyled.
    #[must_use]
    pub const fn font_size(&self) -> Option<u8> {
        self.font_size
    }

    /// Whether the monospace face is asked for.
    #[must_use]
    pub const fn monospace(&self) -> bool {
        self.monospace
    }

    /// The scale: points per frame pixel.
    #[must_use]
    pub fn scale(&self) -> f32 {
        f32::from(self.scale_permille) / 1000.0
    }

    /// How the decision buttons sit.
    #[must_use]
    pub const fn button_layout(&self) -> ButtonLayout {
        self.button_layout
    }
}
