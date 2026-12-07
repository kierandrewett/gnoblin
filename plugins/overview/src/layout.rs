//! Where each workspace's card and each window go in the overview: a pure function of the output, the workspaces and the windows,
//! so the picture iced draws, the window views the compositor draws over it and the hit tests of the pointer all agree.

/// The space between the output's edge and the cards.
const MARGIN: f64 = 48.0;
/// The space between two cards.
const GAP: f64 = 32.0;
/// The height of a card's name under it.
pub(crate) const LABEL: f64 = 30.0;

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

    /// Whether the point is inside.
    pub(crate) fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// The cards of `count` workspaces on `output`: a grid of as many columns as it takes to keep it near square, each card shaped
/// like the output and as large as fits with its name under it, the grid centred. In global coordinates.
pub(crate) fn cards(output: Rect, count: usize) -> Vec<Rect> {
    let count = count.max(1);
    let columns = (count as f64).sqrt().ceil() as usize;
    let rows = count.div_ceil(columns);
    let aspect = if output.height > 0.0 {
        output.width / output.height
    } else {
        16.0 / 10.0
    };
    let across = (output.width - 2.0 * MARGIN - (columns as f64 - 1.0) * GAP) / columns as f64;
    let down = (output.height - 2.0 * MARGIN - rows as f64 * LABEL - (rows as f64 - 1.0) * GAP) / rows as f64;
    let width = across.min(down * aspect).max(1.0).floor();
    let height = (width / aspect).floor();
    let grid_width = columns as f64 * width + (columns as f64 - 1.0) * GAP;
    let grid_height = rows as f64 * (height + LABEL) + (rows as f64 - 1.0) * GAP;
    let left = output.x + ((output.width - grid_width) / 2.0).round();
    let top = output.y + ((output.height - grid_height) / 2.0).round();
    (0..count)
        .map(|index| {
            let (row, column) = (index / columns, index % columns);
            Rect::new(
                left + column as f64 * (width + GAP),
                top + row as f64 * (height + LABEL + GAP),
                width,
                height,
            )
        })
        .collect()
}

/// Where a window of `rect` on `output` goes in `card`: the output scaled down to the card, the window with it.
pub(crate) fn place(window: Rect, output: Rect, card: Rect) -> Rect {
    let scale = if output.width > 0.0 {
        card.width / output.width
    } else {
        1.0
    };
    Rect::new(
        card.x + (window.x - output.x) * scale,
        card.y + (window.y - output.y) * scale,
        window.width * scale,
        window.height * scale,
    )
}

/// The card under the point, counting its name under it.
pub(crate) fn card_at(cards: &[Rect], x: f64, y: f64) -> Option<usize> {
    cards
        .iter()
        .position(|card| Rect::new(card.x, card.y, card.width, card.height + LABEL).contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);

    #[test]
    fn four_workspaces_are_a_two_by_two_grid_of_screen_shaped_cards() {
        let laid = cards(SCREEN, 4);
        assert_eq!(laid.len(), 4);
        assert_eq!(laid[0].y, laid[1].y, "two in a row");
        assert!(laid[2].y > laid[0].y, "two rows");
        for card in &laid {
            assert!(
                (card.width / card.height - 1920.0 / 1080.0).abs() < 0.01,
                "shaped like the screen: {card:?}"
            );
            assert!(card.x >= MARGIN - 1.0 && card.x + card.width <= 1920.0 - MARGIN + 1.0);
            assert!(card.y >= MARGIN - 1.0 && card.y + card.height + LABEL <= 1080.0 - MARGIN + 1.0);
        }
        let centre = (laid[0].x + laid[1].x + laid[1].width) / 2.0;
        assert!((centre - 960.0).abs() <= 1.0, "the grid is centred");
    }

    #[test]
    fn one_workspace_is_one_large_card() {
        let laid = cards(Rect::new(100.0, 50.0, 1280.0, 800.0), 1);
        assert_eq!(laid.len(), 1);
        assert!(laid[0].width > 1000.0);
        assert!(laid[0].x > 100.0, "on its output");
    }

    #[test]
    fn a_window_keeps_its_place_on_the_screen_in_small() {
        let card = Rect::new(100.0, 100.0, 960.0, 540.0);
        let at = place(Rect::new(960.0, 540.0, 480.0, 270.0), SCREEN, card);
        assert_eq!(at, Rect::new(580.0, 370.0, 240.0, 135.0));
    }

    #[test]
    fn the_point_finds_its_card_or_its_name_and_nothing_between() {
        let laid = cards(SCREEN, 2);
        let first = laid[0];
        assert_eq!(card_at(&laid, first.x + 5.0, first.y + 5.0), Some(0));
        assert_eq!(
            card_at(&laid, first.x + 5.0, first.y + first.height + LABEL - 1.0),
            Some(0),
            "its name"
        );
        assert_eq!(
            card_at(&laid, first.x + first.width + GAP / 2.0, first.y + 5.0),
            None,
            "between the cards"
        );
        assert_eq!(card_at(&laid, laid[1].x + 1.0, laid[1].y + 1.0), Some(1));
    }
}
