//! How an output is shown to a person: the same two lines everywhere (`gnoblinctl output list`, the devkit's
//! *Outputs* menu and its stats overlay, the docs), never shortened or summarised (Kieran, 2026-12-06):
//!
//! ```text
//! NESTED-1  1280x800@60  scale 1.50  supersample 2.00
//!           logical 853x533  render 2560x1600 @3.00
//! ```
//!
//! - the mode, its refresh rounded to whole hertz;
//! - `scale` and `supersample` with two decimals (a supersample of one is `1.00`, not left out);
//! - `logical` is the mode divided by the scale, rounded to whole pixels;
//! - `render` is the mode times the supersample, the size of the picture the compositor composes;
//! - `@` is the scale times the supersample with two decimals: how many rendered pixels one logical pixel takes.
//!
//! The second line starts under the mode (the name and two spaces in).

/// An output's numbers as the two lines show them.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputDisplay {
    /// The connector name.
    pub name: String,
    /// The mode's size, in pixels.
    pub width: u32,
    pub height: u32,
    /// The mode's refresh rate, rounded to whole hertz, when the mode names one.
    pub refresh: Option<u32>,
    pub scale: f64,
    pub supersample: f64,
    /// The logical size: the mode divided by the scale, rounded to whole pixels.
    pub logical: (u32, u32),
    /// The size the compositor renders at: the mode times the supersample.
    pub render: (u32, u32),
    /// The scale times the supersample.
    pub effective_scale: f64,
}

/// `side` times `factor`, rounded to a whole number of pixels (and kept in range).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn times(side: u32, factor: f64) -> u32 {
    (f64::from(side) * factor).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// A factor the output's object reports, or one when it reports none that makes sense (zero, negative, not a number).
fn factor(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 { value } else { 1.0 }
}

impl OutputDisplay {
    /// The display of output `name` driven at `mode` (`<width>x<height>[@<refresh>]`, as the `output` object's `mode`
    /// property has it) at `scale` and `supersample`; `None` when the mode is not a size.
    #[must_use]
    pub fn new(name: &str, mode: &str, scale: f64, supersample: f64) -> Option<Self> {
        let (size, refresh) = match mode.split_once('@') {
            Some((size, refresh)) => (size, Some(refresh)),
            None => (mode, None),
        };
        let (width, height) = size.split_once('x')?;
        let (width, height): (u32, u32) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let refresh = refresh
            .and_then(|refresh| refresh.trim().parse::<f64>().ok())
            .filter(|refresh| refresh.is_finite() && *refresh > 0.0)
            .map(|refresh| refresh.round().min(f64::from(u32::MAX)) as u32);
        let (scale, supersample) = (factor(scale), factor(supersample));
        Some(Self {
            name: name.to_owned(),
            width,
            height,
            refresh,
            scale,
            supersample,
            logical: (times(width, 1.0 / scale), times(height, 1.0 / scale)),
            render: (times(width, supersample), times(height, supersample)),
            effective_scale: scale * supersample,
        })
    }

    /// The two lines.
    #[must_use]
    pub fn lines(&self) -> [String; 2] {
        let mode = match self.refresh {
            Some(refresh) => format!("{}x{}@{refresh}", self.width, self.height),
            None => format!("{}x{}", self.width, self.height),
        };
        let indent = " ".repeat(self.name.chars().count() + 2);
        [
            format!(
                "{}  {mode}  scale {:.2}  supersample {:.2}",
                self.name, self.scale, self.supersample
            ),
            format!(
                "{indent}logical {}x{}  render {}x{} @{:.2}",
                self.logical.0, self.logical.1, self.render.0, self.render.1, self.effective_scale
            ),
        ]
    }
}

/// The two lines of output `name` at `mode`, `scale` and `supersample` ([`OutputDisplay`]). A mode that is not a size
/// is shown as it is, with what cannot be worked out from it left as `?`.
#[must_use]
pub fn output_lines(name: &str, mode: &str, scale: f64, supersample: f64) -> [String; 2] {
    if let Some(display) = OutputDisplay::new(name, mode, scale, supersample) {
        return display.lines();
    }
    let (scale, supersample) = (factor(scale), factor(supersample));
    let indent = " ".repeat(name.chars().count() + 2);
    [
        format!("{name}  {mode}  scale {scale:.2}  supersample {supersample:.2}"),
        format!("{indent}logical ?  render ? @{:.2}", scale * supersample),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_lines_are_exactly_kierans() {
        assert_eq!(
            output_lines("NESTED-1", "1280x800@60.000", 1.5, 2.0),
            [
                "NESTED-1  1280x800@60  scale 1.50  supersample 2.00",
                "          logical 853x533  render 2560x1600 @3.00",
            ]
        );
    }

    #[test]
    fn a_fractional_logical_size_rounds_and_a_supersample_of_one_is_shown() {
        let display = OutputDisplay::new("HEADLESS-1", "1366x768@59.951", 1.25, 1.0).unwrap();
        // 1366 / 1.25 = 1092.8, 768 / 1.25 = 614.4.
        assert_eq!(display.logical, (1093, 614));
        assert_eq!(display.render, (1366, 768));
        assert_eq!(display.refresh, Some(60), "59.951 Hz rounds to 60");
        assert_eq!(
            display.lines(),
            [
                "HEADLESS-1  1366x768@60  scale 1.25  supersample 1.00",
                "            logical 1093x614  render 1366x768 @1.25",
            ]
        );
        let render = OutputDisplay::new("DP-1", "2560x1440@144", 1.0, 1.5).unwrap();
        assert_eq!(render.render, (3840, 2160));
        assert!((render.effective_scale - 1.5).abs() < 1e-12);
    }

    #[test]
    fn a_mode_without_a_refresh_or_a_size_and_a_nonsense_factor() {
        assert_eq!(
            output_lines("X-1", "800x600", 1.0, 0.0),
            [
                "X-1  800x600  scale 1.00  supersample 1.00",
                "     logical 800x600  render 800x600 @1.00",
            ],
            "no refresh is no @, and a factor of zero is one"
        );
        assert_eq!(OutputDisplay::new("X-1", "wide", 1.0, 1.0), None);
        assert_eq!(
            output_lines("X-1", "wide", 2.0, 1.0),
            [
                "X-1  wide  scale 2.00  supersample 1.00",
                "     logical ?  render ? @2.00"
            ]
        );
    }
}
