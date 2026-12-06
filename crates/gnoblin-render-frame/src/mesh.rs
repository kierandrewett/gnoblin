//! The cells a renderer draws a quad of a bent layer as.
//!
//! A layer of the frame may carry a mesh over its own rectangle ([`gnoblin_render::Effects::mesh`]). Each quad the layer
//! draws (its content, a shadow or a border grown past it, a background over its frame) is drawn as one quad per cell of
//! the mesh: the shared vertex stage (`quad.wgsl`) takes the cell's place in the quad and how far each of its four corners
//! moves, so the texture and the corner clip stay where the cell is in the quad and only the vertices move. A quad that is
//! not bent is one cell, [`Cell::WHOLE`], that moves nothing.

use gnoblin_render::Mesh;
use gnoblin_types::Rect;

/// One cell of a quad: where it lies in the quad and how its corners move, all in units of the quad (0 to 1 across it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// The cell's corner and size in the quad: `x, y, width, height`.
    pub cell: [f32; 4],
    /// How the top-left and top-right corners move: `dx, dy` of the one, then of the other.
    pub top: [f32; 4],
    /// How the bottom-left and bottom-right corners move.
    pub bottom: [f32; 4],
}

impl Cell {
    /// The whole quad, unmoved.
    pub const WHOLE: Self = Self {
        cell: [0.0, 0.0, 1.0, 1.0],
        top: [0.0; 4],
        bottom: [0.0; 4],
    };

    /// The twelve floats the vertex stage reads: the cell, then the top and the bottom corners' moves.
    #[must_use]
    pub fn floats(&self) -> [f32; 12] {
        let mut out = [0.0; 12];
        out[..4].copy_from_slice(&self.cell);
        out[4..8].copy_from_slice(&self.top);
        out[8..].copy_from_slice(&self.bottom);
        out
    }
}

/// The cells of `quad`, a rectangle of the layer whose rectangle is `layer`, both in the same physical pixels, drawn
/// through `mesh` (logical pixels, `scale` physical pixels to one): the mesh's columns and rows over the quad, each
/// corner moved as the mesh moves that point of the layer. An empty quad or layer is one unmoved cell.
#[must_use]
pub fn cells(mesh: &Mesh, layer: Rect, quad: Rect, scale: f32) -> Vec<Cell> {
    if quad.width == 0 || quad.height == 0 || layer.width == 0 || layer.height == 0 {
        return vec![Cell::WHOLE];
    }
    let (columns, rows) = (mesh.columns(), mesh.rows());
    let (qw, qh) = (f64::from(quad.width), f64::from(quad.height));
    let scale = f64::from(scale);
    // How the grid point (column, row) of the quad moves, in units of the quad.
    let moved = |column: u16, row: u16| -> [f32; 2] {
        let (u, v) = (f64::from(column) / f64::from(columns), f64::from(row) / f64::from(rows));
        let x = f64::from(quad.x) + u * qw;
        let y = f64::from(quad.y) + v * qh;
        let [dx, dy] = mesh.at(
            (x - f64::from(layer.x)) / f64::from(layer.width),
            (y - f64::from(layer.y)) / f64::from(layer.height),
        );
        [(dx * scale / qw) as f32, (dy * scale / qh) as f32]
    };
    let mut out = Vec::with_capacity(usize::from(columns) * usize::from(rows));
    for row in 0..rows {
        for column in 0..columns {
            let [tlx, tly] = moved(column, row);
            let [trx, try_] = moved(column + 1, row);
            let [blx, bly] = moved(column, row + 1);
            let [brx, bry] = moved(column + 1, row + 1);
            out.push(Cell {
                cell: [
                    f32::from(column) / f32::from(columns),
                    f32::from(row) / f32::from(rows),
                    1.0 / f32::from(columns),
                    1.0 / f32::from(rows),
                ],
                top: [tlx, tly, trx, try_],
                bottom: [blx, bly, brx, bry],
            });
        }
    }
    out
}

/// The cells of `quad` for a layer that may be bent: [`cells`] when `mesh` is given, else the one unmoved cell.
#[must_use]
pub fn cells_of(mesh: Option<&Mesh>, layer: Rect, quad: Rect, scale: f32) -> Vec<Cell> {
    match mesh {
        Some(mesh) => cells(mesh, layer, quad, scale),
        None => vec![Cell::WHOLE],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quad_past_the_layer_moves_its_outer_corners_as_the_layers_edge() {
        // The layer's right edge moves 10 logical pixels right; its left edge stays.
        let mesh = Mesh::sampled(1, 1, |u, _| [u * 10.0, 0.0]).expect("a mesh");
        let layer = Rect::new(100, 100, 200, 100);
        // A shadow grown 20 pixels each side, at scale 2 (the layer and the quad are physical pixels).
        let quad = Rect::new(80, 80, 240, 140);
        let cells = cells(&mesh, layer, quad, 2.0);
        assert_eq!(cells.len(), 1);
        let cell = cells[0];
        assert_eq!(cell.cell, [0.0, 0.0, 1.0, 1.0]);
        // The quad's left corners lie past the layer's left edge: they move as it does, not at all.
        assert_eq!((cell.top[0], cell.bottom[0]), (0.0, 0.0));
        // The right corners lie past the right edge, which moves 10 logical pixels: 20 physical, of 240.
        assert!((cell.top[2] - 20.0 / 240.0).abs() < 1e-6, "{cell:?}");
        assert!((cell.bottom[2] - 20.0 / 240.0).abs() < 1e-6, "{cell:?}");
    }

    #[test]
    fn a_flat_quad_is_one_whole_cell() {
        assert_eq!(
            cells_of(None, Rect::new(0, 0, 10, 10), Rect::new(0, 0, 10, 10), 1.0),
            vec![Cell::WHOLE]
        );
        assert_eq!(
            Cell::WHOLE.floats(),
            [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }
}
