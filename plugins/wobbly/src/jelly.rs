//! The physics of one wobbling window: a grid of points over the window, each tied to its rest place by a damped spring and
//! to its neighbours, so a jolt at one side runs across the window and dies away.
//!
//! A point's offset is how far it lags behind where the window is, in logical pixels: the window's `mesh` is these offsets.
//! A move jolts the points away from the grab by the distance moved (the point under the pointer moves with the window, the
//! far side lags), a resize stretches them from the top-left, and an open starts the window a little smaller than it is.

/// Cells across and down the grid.
pub(crate) const COLUMNS: usize = 8;
pub(crate) const ROWS: usize = 8;

/// The points of the grid, row by row.
const POINTS: usize = (COLUMNS + 1) * (ROWS + 1);

/// The longest step of the integration, in seconds: small enough to stay stable at the stiffest spring the settings take.
const MAX_STEP: f64 = 1.0 / 480.0;

/// The longest time one tick advances, in seconds: a stall (a frame missed by far) does not throw the window about.
const MAX_TICK: f64 = 1.0 / 20.0;

/// Below these the window is at rest: offsets in logical pixels, speeds in logical pixels a second.
const REST_OFFSET: f64 = 0.25;
const REST_SPEED: f64 = 2.0;

/// How a window wobbles: the `friction` and `spring` keys of the plugin's block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Feel {
    /// How fast a wobble dies away: 0.1 (long) to 10 (none to speak of).
    pub(crate) friction: f64,
    /// How stiff the window is: 0.5 (soft, slow) to 20 (stiff, quick).
    pub(crate) spring: f64,
}

impl Default for Feel {
    fn default() -> Self {
        Self {
            friction: 3.0,
            spring: 5.0,
        }
    }
}

/// One window's grid.
#[derive(Clone, Debug)]
pub(crate) struct Jelly {
    offsets: [[f64; 2]; POINTS],
    speeds: [[f64; 2]; POINTS],
    /// The window's size, which bounds how far a point may lag.
    size: [f64; 2],
}

/// Where point `index` lies across the window, from 0 to 1.
fn place(index: usize) -> (f64, f64) {
    let (column, row) = (index % (COLUMNS + 1), index / (COLUMNS + 1));
    (column as f64 / COLUMNS as f64, row as f64 / ROWS as f64)
}

impl Jelly {
    /// A window of `width x height` at rest.
    pub(crate) fn new(width: f64, height: f64) -> Self {
        Self {
            offsets: [[0.0; 2]; POINTS],
            speeds: [[0.0; 2]; POINTS],
            size: [width.max(1.0), height.max(1.0)],
        }
    }

    /// The window moved by `dx, dy` while held at `grab` (from 0 to 1 across it): each point lags by the move, the more the
    /// further it is from the grab.
    pub(crate) fn moved(&mut self, dx: f64, dy: f64, grab: (f64, f64)) {
        let farthest = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
            .iter()
            .map(|&(u, v)| ((u - grab.0) * self.size[0]).hypot((v - grab.1) * self.size[1]))
            .fold(1.0_f64, f64::max);
        for (index, offset) in self.offsets.iter_mut().enumerate() {
            let (u, v) = place(index);
            let weight = ((u - grab.0) * self.size[0]).hypot((v - grab.1) * self.size[1]) / farthest;
            offset[0] -= dx * weight;
            offset[1] -= dy * weight;
        }
        self.clamp();
    }

    /// The window grew by `dw, dh` (negative when it shrank), from its top-left: the points lag behind the stretch.
    pub(crate) fn resized(&mut self, dw: f64, dh: f64) {
        for (index, offset) in self.offsets.iter_mut().enumerate() {
            let (u, v) = place(index);
            offset[0] -= dw * u;
            offset[1] -= dh * v;
        }
        self.size = [(self.size[0] + dw).max(1.0), (self.size[1] + dh).max(1.0)];
        self.clamp();
    }

    /// The window opened: it starts a tenth smaller than it is, about its centre, and springs out.
    pub(crate) fn opened(&mut self) {
        for (index, offset) in self.offsets.iter_mut().enumerate() {
            let (u, v) = place(index);
            offset[0] += (0.5 - u) * self.size[0] * 0.1;
            offset[1] += (0.5 - v) * self.size[1] * 0.1;
        }
    }

    /// No point lags further than a third of the window, so a fling never turns the window inside out.
    fn clamp(&mut self) {
        let most = self.size[0].max(self.size[1]) / 3.0;
        for offset in self.offsets.iter_mut().flatten() {
            *offset = offset.clamp(-most, most);
        }
    }

    /// Advances the wobble by `seconds`. Answers whether the window still moves; at rest every offset is zero.
    pub(crate) fn step(&mut self, seconds: f64, feel: Feel) -> bool {
        let stiffness = feel.spring * 100.0;
        let damping = feel.friction * 4.0;
        let total = seconds.clamp(0.0, MAX_TICK);
        let steps = (total / MAX_STEP).ceil().max(1.0);
        let h = total / steps;
        let mut pulls = [[0.0; 2]; POINTS];
        for _ in 0..steps as usize {
            for (index, pull) in pulls.iter_mut().enumerate() {
                let (column, row) = (index % (COLUMNS + 1), index / (COLUMNS + 1));
                let mut sum = [0.0; 2];
                let mut count = 0.0;
                let mut add = |other: usize| {
                    sum[0] += self.offsets[other][0];
                    sum[1] += self.offsets[other][1];
                    count += 1.0;
                };
                if column > 0 {
                    add(index - 1);
                }
                if column < COLUMNS {
                    add(index + 1);
                }
                if row > 0 {
                    add(index - (COLUMNS + 1));
                }
                if row < ROWS {
                    add(index + COLUMNS + 1);
                }
                for axis in 0..2 {
                    let own = self.offsets[index][axis];
                    let neighbours = sum[axis] / count - own;
                    pull[axis] = -stiffness * own + stiffness * neighbours - damping * self.speeds[index][axis];
                }
            }
            for ((offset, speed), pull) in self.offsets.iter_mut().zip(&mut self.speeds).zip(&pulls) {
                for axis in 0..2 {
                    speed[axis] += pull[axis] * h;
                    offset[axis] += speed[axis] * h;
                }
            }
        }
        let resting = self.offsets.iter().flatten().all(|offset| offset.abs() < REST_OFFSET)
            && self.speeds.iter().flatten().all(|speed| speed.abs() < REST_SPEED);
        if resting {
            self.offsets = [[0.0; 2]; POINTS];
            self.speeds = [[0.0; 2]; POINTS];
        }
        !resting
    }

    /// How far the furthest point lags, in logical pixels: how far past its rectangle the window is drawn.
    pub(crate) fn reach(&self) -> f64 {
        self.offsets
            .iter()
            .flatten()
            .fold(0.0, |most, offset| most.max(offset.abs()))
    }

    /// Writes the window's `mesh` into `list`, in place of what it held: the columns, the rows, then each point's offset.
    pub(crate) fn mesh_into(&self, list: &mut Vec<f64>) {
        list.clear();
        list.extend([COLUMNS as f64, ROWS as f64]);
        list.extend(self.offsets.iter().flatten());
    }

    /// The window's `mesh` as a new list.
    #[cfg(test)]
    pub(crate) fn mesh(&self) -> Vec<f64> {
        let mut list = Vec::new();
        self.mesh_into(&mut list);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(jelly: &mut Jelly, feel: Feel) -> usize {
        let mut ticks = 0;
        while jelly.step(1.0 / 60.0, feel) {
            ticks += 1;
            assert!(ticks < 60 * 10, "a wobble dies away within ten seconds");
        }
        ticks
    }

    #[test]
    fn a_move_lags_the_far_side_and_not_the_grab() {
        let mut jelly = Jelly::new(400.0, 300.0);
        jelly.moved(40.0, 0.0, (0.5, 0.0));
        let grab = jelly.offsets[COLUMNS / 2];
        let far = jelly.offsets[POINTS - 1];
        assert_eq!(grab, [0.0, 0.0], "the point under the pointer moves with the window");
        assert!(far[0] < -20.0, "the far corner lags behind the move: {far:?}");
        assert!(jelly.mesh().len() == 2 + POINTS * 2);
    }

    #[test]
    fn a_wobble_overshoots_then_comes_to_rest_at_zero() {
        let mut jelly = Jelly::new(400.0, 300.0);
        jelly.moved(60.0, 0.0, (0.0, 0.0));
        let corner = POINTS - 1;
        let mut crossed = false;
        for _ in 0..120 {
            jelly.step(1.0 / 60.0, Feel::default());
            crossed |= jelly.offsets[corner][0] > 0.5;
        }
        assert!(crossed, "the lagging corner swings past its rest place: it wobbles");
        settle(&mut jelly, Feel::default());
        assert!(
            jelly.mesh()[2..].iter().all(|offset| *offset == 0.0),
            "at rest the mesh is flat"
        );
    }

    #[test]
    fn more_friction_settles_sooner() {
        let jolt = |friction| {
            let mut jelly = Jelly::new(400.0, 300.0);
            jelly.moved(60.0, 30.0, (0.2, 0.1));
            settle(&mut jelly, Feel { friction, spring: 5.0 })
        };
        assert!(jolt(8.0) < jolt(1.0));
    }

    #[test]
    fn a_long_stall_and_the_stiffest_spring_stay_bounded() {
        let mut jelly = Jelly::new(200.0, 200.0);
        jelly.moved(500.0, -500.0, (0.0, 0.0));
        let feel = Feel {
            friction: 0.1,
            spring: 20.0,
        };
        for _ in 0..200 {
            jelly.step(1.0, feel);
            assert!(
                jelly
                    .offsets
                    .iter()
                    .flatten()
                    .all(|offset| offset.is_finite() && offset.abs() < 1000.0)
            );
        }
    }

    #[test]
    fn an_open_starts_smaller_about_the_centre() {
        let mut jelly = Jelly::new(400.0, 300.0);
        jelly.opened();
        assert_eq!(jelly.offsets[0], [20.0, 15.0], "the top-left corner starts inwards");
        assert_eq!(jelly.offsets[POINTS - 1], [-20.0, -15.0], "and the bottom-right too");
    }

    #[test]
    fn a_resize_lags_the_far_edges() {
        let mut jelly = Jelly::new(400.0, 300.0);
        jelly.resized(100.0, 0.0);
        assert_eq!(jelly.offsets[0], [0.0, 0.0], "the top-left stays");
        assert_eq!(jelly.offsets[COLUMNS][0], -100.0, "the right edge lags the stretch");
        assert_eq!(jelly.size, [500.0, 300.0]);
    }
}
