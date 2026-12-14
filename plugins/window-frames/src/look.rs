//! Where a frame's parts sit for a window's size, and which of its pictures a change paints again. No tree is touched here, so
//! the plugin's choices are tested without a compositor.
//!
//! A resize paints nothing: the bar's fill is a one-pixel-wide picture the compositor stretches over the bar (a `buffer` is
//! drawn stretched over its node), the title is a picture of its own as wide as the title, and the buttons keep theirs. Only
//! their places are written. A title wider than the room left of the buttons is painted at the width it shows, once per
//! width.

/// The titlebar's height, in logical pixels: the room above the window's content.
pub(crate) const BAR_HEIGHT: f64 = 28.0;
/// Where the title starts, from the bar's left side.
pub(crate) const TITLE_LEFT: f64 = 8.0;
/// How wide the bar's fill picture is, in logical pixels: it is stretched over the bar.
pub(crate) const FILL_WIDTH: f64 = 1.0;
/// How many window buttons sit at the bar's right, each `BAR_HEIGHT` wide.
pub(crate) const BUTTONS: usize = 3;

/// The left side of the window button `at` (0 is the leftmost) on a bar `width` wide.
pub(crate) fn button_left(width: f64, at: usize) -> f64 {
    width - (BUTTONS - at) as f64 * BAR_HEIGHT
}

/// How wide the title shows on a bar `width` wide when the whole title is `natural` wide: all of it, or the room left of
/// the buttons, rounded up to a whole logical pixel.
pub(crate) fn title_width(width: f64, natural: f64) -> f64 {
    natural.ceil().min(button_left(width, 0) - TITLE_LEFT).max(0.0).floor()
}

/// What the title's picture shows. A resize changes none of it while the whole title fits.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TitleLook {
    pub(crate) text: String,
    pub(crate) width: f64,
    pub(crate) scale: f64,
}

/// What a frame's pictures were last painted with: one of them is painted again only when what it shows changes.
#[derive(Debug, Default)]
pub(crate) struct Painted {
    /// The bar's fill: whether the window had the keyboard, and the scale.
    fill: Option<(bool, f64)>,
    title: Option<TitleLook>,
    /// What each button was painted as.
    buttons: [Option<ButtonLook>; BUTTONS],
}

/// What a window button is painted as: at a scale, with the pointer over it or not, and for the maximise button of a maximised
/// window as the restore button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ButtonLook {
    pub(crate) scale: f64,
    pub(crate) hovered: bool,
    pub(crate) restores: bool,
}

impl Painted {
    /// Whether the bar's fill is to be painted for a window that has the keyboard or not, at `scale`.
    pub(crate) fn wants_fill(&self, focused: bool, scale: f64) -> bool {
        self.fill != Some((focused, scale))
    }

    pub(crate) fn painted_fill(&mut self, focused: bool, scale: f64) {
        self.fill = Some((focused, scale));
    }

    /// Whether the title is to be painted as `look`.
    pub(crate) fn wants_title(&self, look: &TitleLook) -> bool {
        self.title.as_ref() != Some(look)
    }

    pub(crate) fn painted_title(&mut self, look: TitleLook) {
        self.title = Some(look);
    }

    /// Whether the button `at` is to be painted as `look`.
    pub(crate) fn wants_button(&self, at: usize, look: ButtonLook) -> bool {
        self.buttons[at] != Some(look)
    }

    pub(crate) fn painted_button(&mut self, at: usize, look: ButtonLook) {
        self.buttons[at] = Some(look);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Places a frame as the plugin does for each size a window passes through: the window's `width` and `height` changes
    /// each run a place, and every place paints what `Painted` wants. Answers how many times the fill, the title and the
    /// buttons were painted.
    fn resize(painted: &mut Painted, title: &str, natural: f64, sizes: &[(f64, f64)]) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for &(width, _height) in sizes {
            // A drag of a corner changes the width and the height: two places in the same size.
            for _ in 0..2 {
                if painted.wants_fill(true, 1.0) {
                    painted.painted_fill(true, 1.0);
                    counts.0 += 1;
                }
                let look = TitleLook {
                    text: title.to_owned(),
                    width: title_width(width, natural),
                    scale: 1.0,
                };
                if painted.wants_title(&look) {
                    painted.painted_title(look);
                    counts.1 += 1;
                }
                for at in 0..BUTTONS {
                    if painted.wants_button(at, plain(1.0, false)) {
                        painted.painted_button(at, plain(1.0, false));
                        counts.2 += 1;
                    }
                }
            }
        }
        counts
    }

    /// A button of a window that is not maximised.
    fn plain(scale: f64, hovered: bool) -> ButtonLook {
        ButtonLook {
            scale,
            hovered,
            restores: false,
        }
    }

    /// A drag across 400 px of width in 5 px steps, and back, with the height changing too.
    fn drag() -> Vec<(f64, f64)> {
        let out: Vec<(f64, f64)> = (0..=80)
            .map(|step| (600.0 + 5.0 * f64::from(step), 400.0 + 2.0 * f64::from(step)))
            .collect();
        out.iter().chain(out.iter().rev()).copied().collect()
    }

    #[test]
    fn a_resize_of_a_window_whose_title_fits_paints_its_titlebar_once_and_then_only_moves_its_parts() {
        // The bar used to be painted again for every width a drag passed through, about 75 ms of CPU a second on the plugin
        // thread that also answers the drag (2026-12-05 smoothness run).
        let mut painted = Painted::default();
        let counts = resize(&mut painted, "foot", 40.0, &drag());
        assert_eq!(counts, (1, 1, BUTTONS), "fill, title, buttons painted once each");
    }

    #[test]
    fn a_title_wider_than_its_bar_is_painted_at_most_once_per_width_it_shows() {
        let mut painted = Painted::default();
        let sizes = drag();
        let natural = 700.0;
        let mut shown: Vec<f64> = Vec::new();
        for &(width, _) in &sizes {
            let width = title_width(width, natural);
            if shown.last() != Some(&width) {
                shown.push(width);
            }
        }
        let counts = resize(&mut painted, "a very long title", natural, &sizes);
        assert_eq!(counts.0, 1, "the fill is painted once");
        assert_eq!(
            counts.1,
            shown.len(),
            "the title is painted once per width it shows, in order: {shown:?}"
        );
        assert!(
            shown.contains(&natural),
            "a bar wide enough shows the whole title: {shown:?}"
        );
        resize(&mut painted, "a very long title", natural, &[(1000.0, 500.0)]);
        assert_eq!(
            resize(
                &mut painted,
                "a very long title",
                natural,
                &[(1005.0, 500.0), (1100.0, 520.0)]
            ),
            (0, 0, 0),
            "widths at which the whole title fits paint nothing"
        );
    }

    #[test]
    fn focus_scale_and_hover_paint_only_the_picture_they_change() {
        let mut painted = Painted::default();
        resize(&mut painted, "foot", 40.0, &[(600.0, 400.0)]);
        assert!(painted.wants_fill(false, 1.0), "losing the keyboard paints the fill");
        assert!(!painted.wants_title(&TitleLook {
            text: "foot".to_owned(),
            width: 40.0,
            scale: 1.0
        }));
        assert!(painted.wants_button(2, plain(1.0, true)), "a hover paints its button");
        assert!(!painted.wants_button(1, plain(1.0, false)), "and not the others");
        let restore = ButtonLook {
            restores: true,
            ..plain(1.0, false)
        };
        assert!(
            painted.wants_button(1, restore),
            "a maximised window paints its maximise button again, as the restore button"
        );
        assert!(painted.wants_title(&TitleLook {
            text: "foot".to_owned(),
            width: 40.0,
            scale: 2.0
        }));
    }

    #[test]
    fn the_title_stops_left_of_the_buttons_and_is_hidden_on_a_bar_with_no_room() {
        assert_eq!(title_width(600.0, 40.2), 41.0);
        assert_eq!(title_width(200.0, 500.0), 200.0 - 3.0 * BAR_HEIGHT - TITLE_LEFT);
        assert_eq!(title_width(50.0, 500.0), 0.0);
        assert_eq!(button_left(600.0, 0), 600.0 - 3.0 * BAR_HEIGHT);
        assert_eq!(button_left(600.0, 2), 600.0 - BAR_HEIGHT);
    }
}
