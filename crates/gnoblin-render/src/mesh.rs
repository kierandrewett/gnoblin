//! A node drawn as a grid whose vertices a plugin moves: wobbly windows, a page curl, a ripple.
//!
//! A [`Mesh`] is `columns x rows` cells over a rectangle, and a vertex offset at each of the `(columns + 1) x (rows + 1)`
//! grid points, row by row, top-left first, in logical pixels. A point of the rectangle moves by the offsets of the four
//! grid points around it, mixed bilinearly ([`Mesh::at`]); a point outside the rectangle moves as the nearest point of its
//! edge, so a shadow or a border around a node moves with the node's edge.
//!
//! The scene holds a node's mesh over the node's own rectangle (the tree key `mesh`). The frame holds each layer's mesh over
//! the layer's own rectangle ([`Effects::mesh`](crate::Effects::mesh)): the composer resamples the mesh of the nearest
//! ancestor that has one for every layer in its subtree, so a window's content, its titlebar, its popups, its shadow and
//! its border bend as one sheet. The renderers draw a layer with a mesh as one quad per cell, each corner moved by its
//! offset, the texture and the corner clip following the cell's own place in the layer.
//!
//! The vertices are moved and nothing else: the pixels between them are spread over the moved cell, two triangles a cell.
//! A grid of 16 x 16 cells or so is smooth for a window; the most a side has is [`MAX_MESH_CELLS`].

use std::sync::Arc;

use crate::effect::{EffectError, EffectExtent};

/// The most cells a mesh has along a side.
pub const MAX_MESH_CELLS: u16 = 64;

/// The largest offset a vertex may move, in logical pixels, either way.
pub const MAX_MESH_OFFSET: f32 = 16_384.0;

/// A grid of vertex offsets over a rectangle; see the module documentation. One pointer wide, so a layer's effects carry
/// it at no cost when it has none.
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    grid: Arc<Grid>,
}

#[derive(Debug, PartialEq)]
struct Grid {
    columns: u16,
    rows: u16,
    /// `(columns + 1) * (rows + 1)` offsets, row by row.
    offsets: Vec<[f32; 2]>,
}

impl Mesh {
    /// A mesh of `columns x rows` cells with `offsets`, one `[dx, dy]` per grid point, row by row.
    ///
    /// # Errors
    ///
    /// A side outside `1..=`[`MAX_MESH_CELLS`], a number of offsets that is not `(columns + 1) * (rows + 1)`, or an offset
    /// that is not finite or larger than [`MAX_MESH_OFFSET`].
    pub fn new(columns: u16, rows: u16, offsets: Vec<[f32; 2]>) -> Result<Self, EffectError> {
        for (field, side) in [("mesh.columns", columns), ("mesh.rows", rows)] {
            if !(1..=MAX_MESH_CELLS).contains(&side) {
                return Err(EffectError::OutOfRange {
                    field,
                    min: 1.0,
                    max: f32::from(MAX_MESH_CELLS),
                });
            }
        }
        let points = usize::from(columns + 1) * usize::from(rows + 1);
        if offsets.len() != points {
            return Err(EffectError::BadMesh(format!(
                "a mesh of {columns} x {rows} cells has {points} points, got {} offsets",
                offsets.len()
            )));
        }
        for offset in offsets.iter().flatten() {
            if !offset.is_finite() {
                return Err(EffectError::NonFinite { field: "mesh.offset" });
            }
            if offset.abs() > MAX_MESH_OFFSET {
                return Err(EffectError::OutOfRange {
                    field: "mesh.offset",
                    min: -MAX_MESH_OFFSET,
                    max: MAX_MESH_OFFSET,
                });
            }
        }
        Ok(Self {
            grid: Arc::new(Grid { columns, rows, offsets }),
        })
    }

    /// The mesh of the tree key `mesh`: `[columns, rows, dx, dy, dx, dy, ...]`. An empty list is no mesh.
    ///
    /// # Errors
    ///
    /// As [`Mesh::new`], and a list that does not start with two whole numbers.
    pub fn from_list(values: &[f64]) -> Result<Option<Self>, EffectError> {
        let [columns, rows, offsets @ ..] = values else {
            return if values.is_empty() {
                Ok(None)
            } else {
                Err(EffectError::BadMesh(
                    "a mesh is its columns, its rows and then the offsets".to_owned(),
                ))
            };
        };
        let side = |field: &'static str, value: f64| {
            if value.fract() != 0.0 || !(1.0..=f64::from(MAX_MESH_CELLS)).contains(&value) {
                return Err(EffectError::OutOfRange {
                    field,
                    min: 1.0,
                    max: f32::from(MAX_MESH_CELLS),
                });
            }
            Ok(value as u16)
        };
        let (columns, rows) = (side("mesh.columns", *columns)?, side("mesh.rows", *rows)?);
        if offsets.len() % 2 != 0 {
            return Err(EffectError::BadMesh(
                "a mesh's offsets come in pairs, dx then dy".to_owned(),
            ));
        }
        let (pairs, _) = offsets.as_chunks::<2>();
        let pairs = pairs.iter().map(|[dx, dy]| [*dx as f32, *dy as f32]).collect();
        Self::new(columns, rows, pairs).map(Some)
    }

    /// A mesh of `columns x rows` cells whose offsets `offset(u, v)` gives, `u` and `v` the grid point's place from 0 to 1.
    ///
    /// # Errors
    ///
    /// As [`Mesh::new`].
    pub fn sampled(columns: u16, rows: u16, mut offset: impl FnMut(f64, f64) -> [f64; 2]) -> Result<Self, EffectError> {
        let mut offsets = Vec::with_capacity(usize::from(columns + 1) * usize::from(rows + 1));
        for row in 0..=rows {
            for column in 0..=columns {
                let [dx, dy] = offset(
                    f64::from(column) / f64::from(columns.max(1)),
                    f64::from(row) / f64::from(rows.max(1)),
                );
                offsets.push([dx as f32, dy as f32]);
            }
        }
        Self::new(columns, rows, offsets)
    }

    /// The cells along a row.
    #[must_use]
    pub fn columns(&self) -> u16 {
        self.grid.columns
    }

    /// The cells along a column.
    #[must_use]
    pub fn rows(&self) -> u16 {
        self.grid.rows
    }

    /// The offsets, one per grid point, row by row.
    #[must_use]
    pub fn offsets(&self) -> &[[f32; 2]] {
        &self.grid.offsets
    }

    /// The offset of grid point `(column, row)`.
    #[must_use]
    pub fn point(&self, column: u16, row: u16) -> [f32; 2] {
        let column = column.min(self.columns());
        let row = row.min(self.rows());
        self.grid.offsets[usize::from(row) * usize::from(self.columns() + 1) + usize::from(column)]
    }

    /// How far the point at `(u, v)` of the rectangle moves, `u` and `v` from 0 to 1 across it: the offsets of the four
    /// grid points around it, mixed bilinearly. A point outside the rectangle moves as the nearest point of its edge.
    #[must_use]
    pub fn at(&self, u: f64, v: f64) -> [f64; 2] {
        let x = u.clamp(0.0, 1.0) * f64::from(self.columns());
        let y = v.clamp(0.0, 1.0) * f64::from(self.rows());
        let (column, row) = (
            x.floor().min(f64::from(self.columns() - 1)),
            y.floor().min(f64::from(self.rows() - 1)),
        );
        let (fx, fy) = (x - column, y - row);
        let (column, row) = (column as u16, row as u16);
        let corner = |dc: u16, dr: u16| {
            let [dx, dy] = self.point(column + dc, row + dr);
            [f64::from(dx), f64::from(dy)]
        };
        let (a, b, c, d) = (corner(0, 0), corner(1, 0), corner(0, 1), corner(1, 1));
        let mix = |axis: usize| {
            let top = a[axis] + (b[axis] - a[axis]) * fx;
            let bottom = c[axis] + (d[axis] - c[axis]) * fx;
            top + (bottom - top) * fy
        };
        [mix(0), mix(1)]
    }

    /// How far past each side of its rectangle the mesh moves a point, in logical pixels: what a node with this mesh can
    /// draw outside its own rectangle, and so what a change of it damages.
    #[must_use]
    pub fn reach(&self) -> EffectExtent {
        self.offsets().iter().fold(EffectExtent::ZERO, |reach, [dx, dy]| {
            let (dx, dy) = (f64::from(*dx), f64::from(*dy));
            EffectExtent {
                left: reach.left.max(-dx),
                top: reach.top.max(-dy),
                right: reach.right.max(dx),
                bottom: reach.bottom.max(dy),
            }
        })
    }

    /// Whether no vertex moves, so the node draws as a plain rectangle.
    #[must_use]
    pub fn is_flat(&self) -> bool {
        self.offsets().iter().all(|[dx, dy]| *dx == 0.0 && *dy == 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_list_is_the_sides_then_the_offsets_and_a_wrong_count_is_refused() {
        let mesh = Mesh::from_list(&[1.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0, 4.0, 2.0, 4.0])
            .expect("a valid list")
            .expect("a mesh");
        assert_eq!((mesh.columns(), mesh.rows()), (1, 1));
        assert_eq!(mesh.point(1, 1), [2.0, 4.0]);
        assert_eq!(Mesh::from_list(&[]).expect("empty is fine"), None);
        assert!(matches!(
            Mesh::from_list(&[1.0, 1.0, 0.0, 0.0]),
            Err(EffectError::BadMesh(_))
        ));
        assert!(matches!(
            Mesh::from_list(&[0.0, 1.0]),
            Err(EffectError::OutOfRange {
                field: "mesh.columns",
                ..
            })
        ));
        assert!(matches!(
            Mesh::from_list(&[65.0, 1.0]),
            Err(EffectError::OutOfRange {
                field: "mesh.columns",
                ..
            })
        ));
        assert!(matches!(
            Mesh::from_list(&[1.0, 1.0, f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            Err(EffectError::NonFinite { .. })
        ));
    }

    #[test]
    fn a_point_moves_by_the_bilinear_mix_of_its_cell_and_an_outside_point_as_its_edge() {
        let mesh = Mesh::sampled(2, 2, |u, v| [u * 10.0, v * -4.0]).expect("a mesh");
        assert_eq!(mesh.at(0.5, 0.5), [5.0, -2.0]);
        assert_eq!(mesh.at(0.25, 0.75), [2.5, -3.0]);
        assert_eq!(mesh.at(-1.0, 2.0), [0.0, -4.0], "outside, a point moves as its edge");
        let reach = mesh.reach();
        assert_eq!(
            (reach.left, reach.top, reach.right, reach.bottom),
            (0.0, 4.0, 10.0, 0.0)
        );
        assert!(!mesh.is_flat());
        assert!(Mesh::sampled(3, 1, |_, _| [0.0, 0.0]).expect("a mesh").is_flat());
    }
}
