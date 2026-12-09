//! The arithmetic of the plugin: the safe area of an output, and where a window's frame goes to stay inside it. Values only.

use crate::config::Rules;

/// A rectangle in the compositor's logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Rect {
    pub(crate) fn new(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect { x, y, width, height }
    }

    /// The middle of the rectangle.
    pub(crate) fn centre(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// How far `point` is from the rectangle: 0 inside it.
    pub(crate) fn distance_to(&self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.x - x).max(0.0).max(x - (self.x + self.width));
        let dy = (self.y - y).max(0.0).max(y - (self.y + self.height));
        dx.hypot(dy)
    }
}

/// A side that is not a finite number of at least 0 takes nothing.
fn side(value: f64) -> f64 {
    if value.is_finite() { value.max(0.0) } else { 0.0 }
}

/// What windows may use of an `output`: the output less what its layer surfaces reserve (`reserved`: top, right, bottom, left; only
/// when the rules count layer-shell), less the room the plugins' own bars take (`bars`: top, bottom; only when the rules count bar
/// insets) and less the margin the rules keep free. At least a pixel is left on each axis.
pub(crate) fn safe_area(output: Rect, reserved: [f64; 4], bars: [f64; 2], rules: &Rules) -> Rect {
    let [top, right, bottom, left] = if rules.layer_shell {
        reserved.map(side)
    } else {
        [0.0; 4]
    };
    let [bar_top, bar_bottom] = if rules.bar_insets { bars.map(side) } else { [0.0; 2] };
    let top = top + bar_top + rules.margin.top;
    let bottom = bottom + bar_bottom + rules.margin.bottom;
    let left = left + rules.margin.left;
    let right = right + rules.margin.right;
    Rect::new(
        output.x + left,
        output.y + top,
        (output.width - left - right).max(1.0),
        (output.height - top - bottom).max(1.0),
    )
}

/// `frame` moved the least distance that puts all of it inside `area`; its size is kept. A frame as large as the area or larger goes
/// to the area's origin on that axis.
pub(crate) fn keep_inside(frame: Rect, area: Rect) -> Rect {
    let axis = |at: f64, size: f64, start: f64, span: f64| {
        if size >= span {
            start
        } else {
            at.max(start).min(start + span - size)
        }
    };
    Rect::new(
        axis(frame.x, frame.width, area.x, area.width),
        axis(frame.y, frame.height, area.y, area.height),
        frame.width,
        frame.height,
    )
}

/// `frame` shrunk to the area when larger, then moved inside it.
pub(crate) fn fit_into(frame: Rect, area: Rect) -> Rect {
    keep_inside(
        Rect::new(
            frame.x,
            frame.y,
            frame.width.min(area.width),
            frame.height.min(area.height),
        ),
        area,
    )
}

/// The frame round a content rectangle: the content with the room the window's frame takes (top, right, bottom, left) added.
pub(crate) fn grow(content: Rect, inset: [f64; 4]) -> Rect {
    Rect::new(
        content.x - inset[3],
        content.y - inset[0],
        content.width + inset[1] + inset[3],
        content.height + inset[0] + inset[2],
    )
}

/// The content inside a frame: [`grow`] undone.
pub(crate) fn shrink(frame: Rect, inset: [f64; 4]) -> Rect {
    Rect::new(
        frame.x + inset[3],
        frame.y + inset[0],
        (frame.width - inset[1] - inset[3]).max(1.0),
        (frame.height - inset[0] - inset[2]).max(1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Keep, Margin};

    const OUTPUT: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };

    fn rules(layer_shell: bool, bar_insets: bool, margin: Margin) -> Rules {
        Rules {
            layer_shell,
            bar_insets,
            margin,
            keep: Keep::default(),
        }
    }

    #[test]
    fn a_layer_shell_bar_is_taken_off_only_when_layer_shell_counts() {
        let reserved = [40.0, 0.0, 0.0, 0.0];
        let on = safe_area(OUTPUT, reserved, [0.0; 2], &rules(true, true, Margin::ZERO));
        assert_eq!(on, Rect::new(0.0, 40.0, 1000.0, 760.0));
        let off = safe_area(OUTPUT, reserved, [0.0; 2], &rules(false, true, Margin::ZERO));
        assert_eq!(off, OUTPUT);
    }

    #[test]
    fn the_plugins_own_bars_count_only_when_bar_insets_does() {
        let reserved = [40.0, 0.0, 12.0, 0.0];
        let area = safe_area(OUTPUT, reserved, [30.0, 8.0], &rules(false, true, Margin::ZERO));
        assert_eq!(area, Rect::new(0.0, 30.0, 1000.0, 762.0));
        let both = safe_area(OUTPUT, reserved, [30.0, 8.0], &rules(true, true, Margin::ZERO));
        assert_eq!(both, Rect::new(0.0, 70.0, 1000.0, 710.0));
        let neither = safe_area(OUTPUT, reserved, [30.0, 8.0], &rules(false, false, Margin::ZERO));
        assert_eq!(neither, OUTPUT);
        let layer_only = safe_area(OUTPUT, reserved, [30.0, 8.0], &rules(true, false, Margin::ZERO));
        assert_eq!(layer_only, Rect::new(0.0, 40.0, 1000.0, 748.0));
    }

    #[test]
    fn a_margin_is_kept_free_on_every_side() {
        let margin = Margin {
            top: 8.0,
            right: 4.0,
            bottom: 2.0,
            left: 6.0,
        };
        let area = safe_area(OUTPUT, [0.0; 4], [0.0; 2], &rules(true, true, margin));
        assert_eq!(area, Rect::new(6.0, 8.0, 990.0, 790.0));
    }

    #[test]
    fn a_reservation_that_is_not_a_finite_number_of_at_least_0_takes_nothing_and_a_pixel_is_left() {
        let nan = [f64::NAN, -5.0, f64::INFINITY, 0.0];
        let odd = safe_area(OUTPUT, nan, [0.0; 2], &rules(true, true, Margin::ZERO));
        assert_eq!(odd, OUTPUT);
        let all = safe_area(
            OUTPUT,
            [900.0, 0.0, 900.0, 0.0],
            [0.0; 2],
            &rules(true, true, Margin::ZERO),
        );
        assert_eq!((all.width, all.height), (1000.0, 1.0));
    }

    #[test]
    fn the_whole_frame_moves_inside_and_keeps_its_size() {
        let area = Rect::new(0.0, 40.0, 1000.0, 760.0);
        let past = keep_inside(Rect::new(900.0, -50.0, 300.0, 200.0), area);
        assert_eq!(past, Rect::new(700.0, 40.0, 300.0, 200.0));
        let inside = Rect::new(10.0, 50.0, 300.0, 200.0);
        assert_eq!(keep_inside(inside, area), inside);
        let wide = keep_inside(Rect::new(100.0, 100.0, 2000.0, 100.0), area);
        assert_eq!(wide.x, 0.0);
    }

    #[test]
    fn a_frame_larger_than_the_area_shrinks_to_it_when_fitted() {
        let area = Rect::new(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(fit_into(Rect::new(100.0, 100.0, 2000.0, 900.0), area), area);
    }

    #[test]
    fn the_frame_and_the_content_round_trip() {
        let inset = [30.0, 2.0, 2.0, 2.0];
        let content = Rect::new(10.0, 40.0, 300.0, 200.0);
        assert_eq!(shrink(grow(content, inset), inset), content);
        assert_eq!(grow(content, inset), Rect::new(8.0, 10.0, 304.0, 232.0));
    }
}
