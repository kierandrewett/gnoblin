//! Where the panel and each window's slot go: a pure function of the windows' sizes, the thumbnail width and the output, so the
//! picture iced draws and the thumbnails the compositor draws over it line up, and a test can check both.

/// The space around the slots, inside the panel's edge.
pub(crate) const PAD: f64 = 16.0;
/// The space between two slots.
pub(crate) const GAP: f64 = 12.0;
/// The space between a slot's edge and its thumbnail, where the highlight shows.
pub(crate) const INSET: f64 = 8.0;
/// The height of a slot's title under its thumbnail.
pub(crate) const TITLE: f64 = 26.0;
/// A thumbnail's box is this much as high as it is wide.
pub(crate) const RATIO: f64 = 0.625;
/// The share of the output the panel may take, across and down.
const SHARE: f64 = 0.9;
/// The narrowest a thumbnail gets when many windows have to fit.
const SMALLEST: f64 = 48.0;

/// A rectangle in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Rect {
    pub(crate) const fn new(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect { x, y, width, height }
    }
}

/// Where everything goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Arrangement {
    /// The panel, in global coordinates.
    pub(crate) panel: Rect,
    /// The width of a thumbnail's box: the configured one, or less when the windows would not fit.
    pub(crate) thumbnail: f64,
    /// The slots in a row.
    pub(crate) columns: usize,
    /// Each window's slot, relative to the panel, in the order given.
    pub(crate) slots: Vec<Rect>,
    /// Each window's thumbnail in global coordinates: its picture scaled to fit the box, centred in it.
    pub(crate) thumbnails: Vec<Rect>,
}

impl Arrangement {
    /// The width and height of one slot.
    pub(crate) fn slot_size(&self) -> (f64, f64) {
        slot_size(self.thumbnail)
    }
}

fn slot_size(thumbnail: f64) -> (f64, f64) {
    (
        thumbnail + 2.0 * INSET,
        (thumbnail * RATIO).round() + 2.0 * INSET + TITLE,
    )
}

/// The slots of `count` windows of thumbnails `thumbnail` wide in rows of at most `columns`: the panel's size, and each slot
/// relative to the panel. A last row that is not full is centred.
fn grid(count: usize, thumbnail: f64, columns: usize) -> ((f64, f64), Vec<Rect>) {
    let (slot_width, slot_height) = slot_size(thumbnail);
    let rows = count.div_ceil(columns);
    let width = columns as f64 * slot_width + (columns as f64 - 1.0) * GAP + 2.0 * PAD;
    let height = rows as f64 * slot_height + (rows as f64 - 1.0) * GAP + 2.0 * PAD;
    let slots = (0..count)
        .map(|index| {
            let (row, column) = (index / columns, index % columns);
            let in_row = (count - row * columns).min(columns);
            let row_width = in_row as f64 * slot_width + (in_row as f64 - 1.0) * GAP;
            let left = PAD + (width - 2.0 * PAD - row_width) / 2.0;
            Rect::new(
                left + column as f64 * (slot_width + GAP),
                PAD + row as f64 * (slot_height + GAP),
                slot_width,
                slot_height,
            )
        })
        .collect();
    ((width, height), slots)
}

/// Arranges windows of `sizes` (each window's width and height) in a panel centred on `output`, thumbnails `thumbnail` wide
/// unless that would not fit in nine tenths of the output: then smaller, down to 48 pixels.
pub(crate) fn arrange(sizes: &[(f64, f64)], thumbnail: f64, output: Rect) -> Arrangement {
    let count = sizes.len().max(1);
    let room = (output.width * SHARE, output.height * SHARE);
    let mut thumbnail = thumbnail.max(SMALLEST);
    let (columns, (panel, slots)) = loop {
        let (slot_width, _) = slot_size(thumbnail);
        let fit = (((room.0 - 2.0 * PAD + GAP) / (slot_width + GAP)).floor() as usize).max(1);
        let columns = fit.min(count);
        let laid = grid(count, thumbnail, columns);
        if laid.0.1 <= room.1 || thumbnail <= SMALLEST {
            break (columns, laid);
        }
        thumbnail = (thumbnail * 0.85).max(SMALLEST).floor();
    };
    let panel = Rect::new(
        (output.x + (output.width - panel.0) / 2.0).round(),
        (output.y + (output.height - panel.1) / 2.0).round(),
        panel.0,
        panel.1,
    );
    let box_height = (thumbnail * RATIO).round();
    let thumbnails = sizes
        .iter()
        .zip(&slots)
        .map(|(&(width, height), slot)| {
            let scale = if width > 0.0 && height > 0.0 {
                (thumbnail / width).min(box_height / height)
            } else {
                1.0
            };
            let (shown_width, shown_height) = (width * scale, height * scale);
            Rect::new(
                panel.x + slot.x + INSET + (thumbnail - shown_width) / 2.0,
                panel.y + slot.y + INSET + (box_height - shown_height) / 2.0,
                shown_width,
                shown_height,
            )
        })
        .collect();
    Arrangement {
        panel,
        thumbnail,
        columns,
        slots: slots.into_iter().take(sizes.len()).collect(),
        thumbnails,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);

    #[test]
    fn a_few_windows_sit_in_one_row_centred_on_the_output() {
        let laid = arrange(&[(800.0, 600.0), (1200.0, 400.0), (300.0, 900.0)], 200.0, SCREEN);
        assert_eq!(laid.columns, 3);
        assert_eq!(laid.thumbnail, 200.0);
        let (slot_width, slot_height) = laid.slot_size();
        assert_eq!(laid.panel.width, 3.0 * slot_width + 2.0 * GAP + 2.0 * PAD);
        assert_eq!(laid.panel.height, slot_height + 2.0 * PAD);
        assert_eq!(laid.panel.x, ((1920.0 - laid.panel.width) / 2.0).round());
        assert_eq!(laid.slots[1].x, PAD + slot_width + GAP);
    }

    #[test]
    fn a_thumbnail_keeps_its_windows_shape_inside_its_box() {
        let laid = arrange(&[(1200.0, 400.0), (300.0, 900.0)], 200.0, SCREEN);
        let wide = laid.thumbnails[0];
        assert!((wide.width - 200.0).abs() < 1e-9, "a wide window fills the box's width");
        assert!((wide.width / wide.height - 3.0).abs() < 1e-9, "and keeps its shape");
        let tall = laid.thumbnails[1];
        assert!(
            (tall.height - 125.0).abs() < 1e-9,
            "a tall window fills the box's height"
        );
        let slot = laid.slots[1];
        let centre = laid.panel.x + slot.x + INSET + 100.0;
        assert!(
            (tall.x + tall.width / 2.0 - centre).abs() < 1e-9,
            "centred across its box"
        );
    }

    #[test]
    fn many_windows_wrap_into_rows_and_the_last_row_is_centred() {
        let sizes = vec![(800.0, 600.0); 12];
        let laid = arrange(&sizes, 200.0, SCREEN);
        assert!(laid.columns < 12);
        assert!(laid.panel.width <= 1920.0 * 0.9);
        let last = laid.slots.last().expect("a last slot");
        let first_of_last_row = laid.slots[(12 / laid.columns) * laid.columns];
        assert!(first_of_last_row.x > laid.slots[0].x, "a short last row is centred");
        assert!(last.y > laid.slots[0].y);
    }

    #[test]
    fn too_many_windows_for_the_height_get_smaller_thumbnails() {
        let sizes = vec![(800.0, 600.0); 60];
        let laid = arrange(&sizes, 400.0, Rect::new(0.0, 0.0, 1280.0, 720.0));
        assert!(laid.thumbnail < 400.0);
        assert!(laid.panel.height <= 720.0 * 0.9 || laid.thumbnail == 48.0);
        assert!(laid.panel.width <= 1280.0 * 0.9);
    }
}
