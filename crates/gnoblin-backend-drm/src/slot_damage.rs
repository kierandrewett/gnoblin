//! What each scan-out buffer of an output has missed, whichever renderer draws it.
//!
//! An output composes into its renderer's persistent target and the buffers alternate, so a buffer shows what the target
//! held two frames ago. Each slot therefore keeps the damage of every frame it has not been written for
//! ([`SlotDamage`]); the copy into the buffer writes that union and the same rectangles go to the plane as
//! `FB_DAMAGE_CLIPS`. The GLES and the Vulkan output keep the same record ([`crate::gles`], [`crate::vulkan`]).
//!
//! # Failure modes first
//!
//! 1. **A slot is shown stale.** The frame before it damaged pixels the slot was not written for: a slot's missed
//!    damage is the union of every frame since its own last write (`a_slot_is_written_for_what_the_other_slot_drew`).
//! 2. **A buffer nobody wrote is shown.** A new slot, a resized target and a rebuilt renderer all start as
//!    everything missed (`a_new_slot_misses_everything`).
//! 3. **A refused copy loses the damage.** The missed rectangles are cleared only after every copy succeeded, so the
//!    retry writes them again (`a_slot_that_was_not_written_keeps_what_it_missed`).
//! 4. **The renderer repaints more than the frame says.** A magnifier or a colour matrix reads and rewrites the whole
//!    output, so a frame with one, and the frame after it, misses everything (`a_filter_widens_the_damage_for_two_frames`).
//! 5. **A turned output's damage lands on the wrong pixels of the panel.** The frame is composed upright and the
//!    scan-out pass turns it, so a damaged rectangle of the frame is the rectangle of the panel that shows it
//!    ([`frame_rect_on_panel`]), and a change of turn misses everything: a half turn keeps the buffers, which still
//!    hold the other way up (`a_turned_output_misses_the_panel_pixels_that_show_its_damage`).

use gnoblin_render_frame::frame::{ColourMatrix, OutputFrame};
use gnoblin_render_frame::geometry::{frame_rect_on_panel, physical_rect};
use gnoblin_types::{Orientation, Rect, Scale, Size};

/// The most rectangles a slot remembers; past it they are one bounding rectangle, so a slot that sat out a long run of
/// scattered damage does not grow a list.
const MOST_RECTS: usize = 32;

/// What one slot has not been written for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Missed {
    /// The whole buffer: nothing was ever written, or the target was replaced.
    Everything,
    /// These rectangles, in the buffer's pixels.
    Rects(Vec<Rect>),
}

/// The damage each scan-out slot has missed: what to write into it before it is shown, and what to tell the plane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlotDamage {
    /// The buffer's extent, which damage is clipped to.
    bounds: Rect,
    slots: Vec<Missed>,
    /// Whether the frame last added was repainted whole by a magnifier or a colour matrix, so the next frame is too.
    filtered: bool,
    /// How the panel is turned from the frame, as of the frame last added.
    orientation: Orientation,
}

impl SlotDamage {
    /// `slots` slots of a buffer of `shown` pixels, none of them written yet.
    pub(crate) fn new(slots: usize, shown: Size) -> Self {
        Self {
            bounds: Rect::new(0, 0, shown.width, shown.height),
            slots: vec![Missed::Everything; slots],
            filtered: false,
            orientation: Orientation::Normal,
        }
    }

    /// Every slot missed what `frame` repainted in a target of `composed` pixels at `scale`, on a panel turned by
    /// `orientation`: its damage, or the whole buffer when the frame or the one before it filters the output, or when
    /// the turn changed since the frame before.
    pub(crate) fn add_frame(&mut self, frame: &OutputFrame, scale: Scale, composed: Size, orientation: Orientation) {
        if orientation != self.orientation {
            self.orientation = orientation;
            self.add_everything();
        }
        let filtering = filters(frame);
        let widened = filtering || self.filtered;
        self.filtered = filtering;
        let shown = Size::new(self.bounds.width, self.bounds.height);
        self.add(&frame_damage(frame, scale, composed, shown, orientation, widened));
    }

    /// Every slot missed `damage`, which a frame drew into the target. Pixels outside the buffer are dropped.
    pub(crate) fn add(&mut self, damage: &[Rect]) {
        let clipped: Vec<Rect> = damage
            .iter()
            .filter_map(|rect| rect.intersection(self.bounds))
            .collect();
        if clipped.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            let Missed::Rects(held) = slot else { continue };
            held.extend_from_slice(&clipped);
            if held.len() > MOST_RECTS {
                let bound = held.iter().copied().reduce(Rect::union);
                *held = bound.into_iter().collect();
            }
        }
    }

    /// Every slot missed everything: the target was replaced, or the renderer was rebuilt and holds no pixels. The new
    /// target has no filtered frame behind it.
    pub(crate) fn add_everything(&mut self) {
        self.slots.fill(Missed::Everything);
        self.filtered = false;
    }

    /// What `slot` must be written with before it is shown. A slot that does not exist has none.
    pub(crate) fn missed(&self, slot: usize) -> Vec<Rect> {
        match self.slots.get(slot) {
            Some(Missed::Everything) => vec![self.bounds],
            Some(Missed::Rects(rects)) => rects.clone(),
            None => Vec::new(),
        }
    }

    /// `slot` was written with everything it had missed.
    pub(crate) fn written(&mut self, slot: usize) {
        if let Some(entry) = self.slots.get_mut(slot) {
            *entry = Missed::Rects(Vec::new());
        }
    }
}

/// Whether `frame` makes the renderer repaint the whole output: a magnifier or a colour matrix reads and rewrites every
/// pixel, so the pixels it does not damage change too.
#[must_use]
fn filters(frame: &OutputFrame) -> bool {
    let magnified = frame.view().is_some_and(|view| view.zoom != 1.0);
    let tinted = frame
        .colour_matrix()
        .is_some_and(|matrix| matrix.rows != ColourMatrix::IDENTITY.rows);
    magnified || tinted
}

/// The damage of `frame` in the scan-out buffer's pixels.
///
/// The frame's rectangles are logical; the target is `composed` pixels across and the buffer `shown`, which is the
/// same unless the output is supersampled or turned. A supersampled rectangle covers every shown pixel it touches, and
/// a turned one is the rectangle of the panel that shows it. `widened` is whether the renderer repaints the whole
/// output for this frame ([`filters`], now or the frame before).
#[must_use]
fn frame_damage(
    frame: &OutputFrame,
    scale: Scale,
    composed: Size,
    shown: Size,
    orientation: Orientation,
    widened: bool,
) -> Vec<Rect> {
    let target = Rect::new(0, 0, composed.width, composed.height);
    if widened {
        return vec![Rect::new(0, 0, shown.width, shown.height)];
    }
    // The buffer turned back upright: the frame at the buffer's resolution.
    let upright = if orientation.swaps_axes() {
        shown.swapped()
    } else {
        shown
    };
    frame
        .damage()
        .iter()
        .filter_map(|rect| {
            let physical = physical_rect(*rect, scale);
            Rect::new(
                physical.loc.x,
                physical.loc.y,
                physical.size.w.max(0).unsigned_abs(),
                physical.size.h.max(0).unsigned_abs(),
            )
            .intersection(target)
        })
        .map(|rect| frame_rect_on_panel(orientation, shown_rect(rect, composed, upright), upright))
        .collect()
}

/// `rect`, a rectangle of the target, as the rectangle of the buffer that covers every pixel it averages into.
#[must_use]
fn shown_rect(rect: Rect, composed: Size, shown: Size) -> Rect {
    if composed == shown {
        return rect;
    }
    let along = |start: i32, length: u32, from: u32, to: u32| -> (i32, u32) {
        let first = u64::from(start.max(0).unsigned_abs()) * u64::from(to) / u64::from(from.max(1));
        let end = (u64::from(start.max(0).unsigned_abs()) + u64::from(length)) * u64::from(to);
        let last = end.div_ceil(u64::from(from.max(1)));
        (
            i32::try_from(first).unwrap_or(i32::MAX),
            u32::try_from(last.saturating_sub(first)).unwrap_or(u32::MAX),
        )
    };
    let (x, width) = along(rect.x, rect.width, composed.width, shown.width);
    let (y, height) = along(rect.y, rect.height, composed.height, shown.height);
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render_frame::frame::View;

    fn size(width: u32, height: u32) -> Size {
        Size::new(width, height)
    }

    #[test]
    fn a_new_slot_misses_everything() {
        let damage = SlotDamage::new(2, size(100, 50));
        for slot in 0..2 {
            assert_eq!(
                damage.missed(slot),
                [Rect::new(0, 0, 100, 50)],
                "slot {slot} was never written"
            );
        }
        assert!(damage.missed(2).is_empty(), "a slot that does not exist misses nothing");
    }

    #[test]
    fn a_slot_is_written_for_what_the_other_slot_drew() {
        let mut damage = SlotDamage::new(2, size(100, 50));
        // The first two frames are the first writes of both slots, which miss everything.
        damage.add(&[Rect::new(0, 0, 10, 10)]);
        damage.written(0);
        damage.add(&[Rect::new(20, 0, 10, 10)]);
        damage.written(1);
        // Slot 0 was written before the second frame, so it missed that one; slot 1 missed nothing yet.
        assert_eq!(damage.missed(0), [Rect::new(20, 0, 10, 10)]);
        assert!(damage.missed(1).is_empty());
        // The third frame lands in slot 0: the second frame's damage and its own.
        damage.add(&[Rect::new(40, 20, 5, 5)]);
        assert_eq!(damage.missed(0), [Rect::new(20, 0, 10, 10), Rect::new(40, 20, 5, 5)]);
        damage.written(0);
        // Slot 1 missed that frame too, and only that one.
        assert_eq!(damage.missed(1), [Rect::new(40, 20, 5, 5)]);
    }

    #[test]
    fn a_slot_that_was_not_written_keeps_what_it_missed() {
        let mut damage = SlotDamage::new(2, size(100, 50));
        damage.written(0);
        damage.add(&[Rect::new(1, 1, 3, 3)]);
        let first = damage.missed(0);
        // The copy failed: nothing was marked written, and the retry sees the same rectangles.
        assert_eq!(damage.missed(0), first);
        damage.add(&[Rect::new(1, 1, 3, 3)]);
        assert!(damage.missed(0).contains(&Rect::new(1, 1, 3, 3)));
    }

    #[test]
    fn damage_outside_the_buffer_is_dropped_and_scattered_damage_is_bounded() {
        let mut damage = SlotDamage::new(1, size(100, 50));
        damage.written(0);
        damage.add(&[Rect::new(200, 200, 10, 10)]);
        assert!(
            damage.missed(0).is_empty(),
            "a rectangle outside the buffer misses nothing"
        );
        damage.add(&[Rect::new(90, 40, 40, 40)]);
        assert_eq!(
            damage.missed(0),
            [Rect::new(90, 40, 10, 10)],
            "a rectangle is clipped to the buffer"
        );
        damage.written(0);
        for step in 0..=MOST_RECTS as i32 {
            damage.add(&[Rect::new(step, 0, 1, 1)]);
        }
        let missed = damage.missed(0);
        assert_eq!(missed.len(), 1, "past the limit the slot keeps one bounding rectangle");
        assert_eq!(missed[0], Rect::new(0, 0, MOST_RECTS as u32 + 1, 1));
    }

    #[test]
    fn everything_is_missed_again_after_a_new_target() {
        let mut damage = SlotDamage::new(2, size(100, 50));
        damage.written(0);
        damage.written(1);
        damage.add_everything();
        assert_eq!(damage.missed(0), [Rect::new(0, 0, 100, 50)]);
        assert_eq!(damage.missed(1), [Rect::new(0, 0, 100, 50)]);
    }

    fn damaged(rect: Rect) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.push_damage(rect);
        frame
    }

    #[test]
    fn a_frame_damages_the_buffer_by_its_scale() {
        let frame = damaged(Rect::new(10, 5, 20, 10));
        let whole = size(400, 200);
        assert_eq!(
            frame_damage(&frame, Scale::integral(2), whole, whole, Orientation::Normal, false),
            [Rect::new(20, 10, 40, 20)],
            "logical rectangles are scaled to the target's pixels"
        );
        assert_eq!(
            frame_damage(
                &damaged(Rect::new(390, 190, 50, 50)),
                Scale::integral(1),
                whole,
                whole,
                Orientation::Normal,
                false
            ),
            [Rect::new(390, 190, 10, 10)],
            "what lies past the target is clipped"
        );
    }

    #[test]
    fn a_supersampled_target_damages_every_shown_pixel_it_touches() {
        let composed = size(400, 200);
        let shown = size(200, 100);
        // The target pixels 3..=6 across average into the shown pixels 1..=3.
        let frame = damaged(Rect::new(3, 3, 4, 1));
        assert_eq!(
            frame_damage(&frame, Scale::integral(1), composed, shown, Orientation::Normal, false),
            [Rect::new(1, 1, 3, 1)]
        );
    }

    #[test]
    fn a_filter_widens_the_damage_for_two_frames() {
        let mut frame = damaged(Rect::new(0, 0, 2, 2));
        assert!(!filters(&frame));
        frame.set_view(View::new(2.0, 10.0, 10.0));
        assert!(filters(&frame), "a magnifier repaints the whole output");
        let whole = size(100, 50);
        assert_eq!(
            frame_damage(&frame, Scale::integral(1), whole, whole, Orientation::Normal, true),
            [Rect::new(0, 0, 100, 50)]
        );
        let mut tinted = damaged(Rect::new(0, 0, 2, 2));
        tinted.set_colour_matrix(Some(ColourMatrix::IDENTITY));
        assert!(!filters(&tinted), "an identity matrix changes nothing");
    }

    #[test]
    fn a_matrix_that_changes_a_colour_widens_the_damage() {
        let mut rows = ColourMatrix::IDENTITY.rows;
        rows[0][0] = 0.5;
        let mut frame = damaged(Rect::new(0, 0, 2, 2));
        frame.set_colour_matrix(ColourMatrix::new(rows));
        assert!(filters(&frame), "a matrix that dims red repaints the whole output");
    }

    #[test]
    fn a_filtered_frame_and_the_one_after_it_miss_the_whole_buffer() {
        let whole = size(100, 50);
        let mut damage = SlotDamage::new(1, whole);
        damage.written(0);
        let mut magnified = damaged(Rect::new(0, 0, 2, 2));
        magnified.set_view(View::new(2.0, 10.0, 10.0));
        damage.add_frame(&magnified, Scale::integral(1), whole, Orientation::Normal);
        assert_eq!(
            damage.missed(0),
            [Rect::new(0, 0, 100, 50)],
            "a magnified frame repaints everything"
        );
        damage.written(0);
        damage.add_frame(
            &damaged(Rect::new(0, 0, 2, 2)),
            Scale::integral(1),
            whole,
            Orientation::Normal,
        );
        assert_eq!(
            damage.missed(0),
            [Rect::new(0, 0, 100, 50)],
            "the frame after it repaints everything, which the magnifier left filtered"
        );
        damage.written(0);
        damage.add_frame(
            &damaged(Rect::new(0, 0, 2, 2)),
            Scale::integral(1),
            whole,
            Orientation::Normal,
        );
        assert_eq!(damage.missed(0), [Rect::new(0, 0, 2, 2)], "then only the damage again");
    }

    #[test]
    fn a_turned_output_misses_the_panel_pixels_that_show_its_damage() {
        // A 100x50 panel on its side shows a frame composed upright at 50x100, turned a quarter counter-clockwise: the
        // frame's right edge is the panel's top edge, so the frame's top-right corner is the panel's top-left.
        let panel = size(100, 50);
        let frame = size(50, 100);
        let mut damage = SlotDamage::new(1, panel);
        damage.add_frame(
            &damaged(Rect::new(0, 0, 1, 1)),
            Scale::integral(1),
            frame,
            Orientation::Rotate90,
        );
        damage.written(0);
        let corner = Rect::new(40, 0, 10, 20);
        damage.add_frame(&damaged(corner), Scale::integral(1), frame, Orientation::Rotate90);
        assert_eq!(damage.missed(0), [Rect::new(0, 0, 20, 10)]);
        // Every panel pixel named shows a pixel of the damaged rectangle, by the mapping input is turned back with.
        for (x, y) in [(0, 0), (19, 0), (0, 9), (19, 9)] {
            let [across, down] = gnoblin_render_frame::geometry::panel_to_frame(
                Orientation::Rotate90,
                [(f64::from(x) + 0.5) / 100.0, (f64::from(y) + 0.5) / 50.0],
            );
            let shown = ((across * 50.0) as i32, (down * 100.0) as i32);
            assert!(
                corner.contains(gnoblin_types::Point::new(shown.0, shown.1)),
                "panel pixel {x},{y} shows frame pixel {shown:?}"
            );
        }
        // Turned back upright, the buffers hold the frame the other way round: everything is missed.
        damage.written(0);
        damage.add_frame(
            &damaged(Rect::new(0, 0, 1, 1)),
            Scale::integral(1),
            panel,
            Orientation::Normal,
        );
        assert_eq!(damage.missed(0), [Rect::new(0, 0, 100, 50)]);
        damage.written(0);
        damage.add_frame(
            &damaged(Rect::new(0, 0, 1, 1)),
            Scale::integral(1),
            panel,
            Orientation::Rotate180,
        );
        assert_eq!(
            damage.missed(0),
            [Rect::new(0, 0, 100, 50)],
            "a half turn keeps the buffers' size and still misses everything"
        );
    }
}
