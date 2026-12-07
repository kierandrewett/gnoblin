//! Where each face of the cube stands. The faces stand around a vertical axis behind the output, one per workspace, so the
//! front face fills the output exactly when the cube is not turned; with three or more workspaces they close into a prism
//! (four make a cube), and two stand back to back.

/// The cube of `faces` faces, each the output's `width`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cube {
    pub(crate) faces: usize,
    pub(crate) width: f64,
}

/// Where one face stands: its offset in the output's plane and its depth, and its turn about the vertical axis in radians,
/// the unit of a node's `rotation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    pub(crate) x: f64,
    pub(crate) z: f64,
    pub(crate) rotation: f64,
}

impl Cube {
    /// The angle between two faces, in degrees.
    pub(crate) fn step(self) -> f64 {
        360.0 / self.faces.max(1) as f64
    }

    /// How far the axis stands behind the output: the distance from the axis to the middle of a face. Two faces stand as
    /// three would, so they keep some depth between them.
    pub(crate) fn apothem(self) -> f64 {
        let sides = self.faces.max(3) as f64;
        (self.width / 2.0) / (std::f64::consts::PI / sides).tan()
    }

    /// Where the face `rank` places after the front one stands with the cube turned by `turn` degrees and pushed `back`
    /// pixels away. The next face stands on the right, so a positive turn brings the faces on the left round to the front.
    pub(crate) fn place(self, rank: usize, turn: f64, back: f64) -> Placement {
        let degrees = rank as f64 * self.step() + turn;
        let rotation = degrees.to_radians();
        let (sin, cos) = rotation.sin_cos();
        let apothem = self.apothem();
        Placement {
            x: apothem * sin,
            z: apothem * cos - apothem - back,
            rotation,
        }
    }

    /// The turn a drag of `dx` pixels gives: the output's width turns one face.
    pub(crate) fn turn_for(self, dx: f64) -> f64 {
        dx / self.width.max(1.0) * self.step()
    }

    /// The whole number of faces `turn` is nearest to, and that turn. A positive number of faces is that many workspaces
    /// before the one shown.
    pub(crate) fn snap(self, turn: f64) -> (i64, f64) {
        let faces = (turn / self.step()).round();
        (faces as i64, faces * self.step())
    }

    /// The place in a list of `self.faces` workspaces that is `faces` before `from`, round the end of the list.
    pub(crate) fn before(self, from: usize, faces: i64) -> usize {
        let count = self.faces.max(1) as i64;
        (from as i64 - faces).rem_euclid(count) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    const FOUR: Cube = Cube {
        faces: 4,
        width: 1000.0,
    };

    #[test]
    fn the_front_face_fills_the_output_when_the_cube_is_not_turned() {
        assert_eq!(
            FOUR.place(0, 0.0, 0.0),
            Placement {
                x: 0.0,
                z: 0.0,
                rotation: 0.0
            }
        );
    }

    #[test]
    fn four_faces_close_into_a_cube() {
        assert!(near(FOUR.apothem(), 500.0), "the axis is half a face behind the output");
        let right = FOUR.place(1, 0.0, 0.0);
        assert!(
            near(right.x, 500.0) && near(right.z, -500.0) && near(right.rotation, std::f64::consts::FRAC_PI_2),
            "the next face is on the right: {right:?}"
        );
        let back = FOUR.place(2, 0.0, 0.0);
        assert!(near(back.x, 0.0) && near(back.z, -1000.0), "{back:?}");
        // Turned a quarter, the face before the front one comes round to the front.
        let left = FOUR.place(3, 90.0, 0.0);
        assert!(near(left.x, 0.0) && near(left.z, 0.0), "{left:?}");
    }

    #[test]
    fn pushing_the_cube_back_moves_every_face_away() {
        for rank in 0..4 {
            let at = FOUR.place(rank, 30.0, 0.0);
            let back = FOUR.place(rank, 30.0, 200.0);
            assert!(near(back.z, at.z - 200.0) && near(back.x, at.x));
        }
    }

    #[test]
    fn a_drag_across_the_output_turns_one_face_and_snaps_to_the_nearest() {
        assert!(near(FOUR.turn_for(1000.0), 90.0));
        assert!(near(FOUR.turn_for(-500.0), -45.0));
        assert_eq!(FOUR.snap(40.0), (0, 0.0));
        assert_eq!(FOUR.snap(50.0), (1, 90.0));
        assert_eq!(FOUR.snap(-140.0), (-2, -180.0));
    }

    #[test]
    fn the_workspace_a_snap_shows_wraps_round_the_list() {
        assert_eq!(
            FOUR.before(0, 1),
            3,
            "a turn right shows the workspace before the first: the last"
        );
        assert_eq!(
            FOUR.before(3, -1),
            0,
            "a turn left shows the one after the last: the first"
        );
        assert_eq!(FOUR.before(1, 6), 3);
    }

    #[test]
    fn two_faces_stand_back_to_back_with_depth_between_them() {
        let two = Cube {
            faces: 2,
            width: 1000.0,
        };
        let back = two.place(1, 0.0, 0.0);
        assert!(
            back.z < -500.0 && near(back.x.abs(), 0.0) && near(back.rotation, std::f64::consts::PI),
            "{back:?}"
        );
    }
}
