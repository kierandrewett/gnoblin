//! The room the plugins' own bars reserve along the edges of the outputs: [`Reservations`].
//!
//! Every plugin that has a bar of its own says how much room it takes on an output (`desks.reserve`, the table's `output_reserve`). The
//! library keeps each plugin's share apart, by output and by the generation that made it, so a plugin that reserves again replaces only its
//! own, and a plugin that stops gives back only its own. What it writes to the screen node (`reserve`) is their sum, per edge: the
//! compositor adds that to what the output's layer surfaces reserve and publishes the total as the screen's `reserved`.

use std::collections::BTreeMap;

use gnoblin_core_abi::GnoblinCtx;

use crate::state::NodeId;

/// The most one side may reserve: what an inset of the compositor holds.
pub(crate) const MOST: u32 = i32::MAX as u32;

/// The four sides of a reservation: top, right, bottom, left, in whole pixels.
pub(crate) type Sides = [u32; 4];

/// What each plugin reserved on each output.
#[derive(Debug, Default)]
pub(crate) struct Reservations {
    shares: BTreeMap<(NodeId, GnoblinCtx), Sides>,
}

impl Reservations {
    /// `owner`'s share of `output` is now `sides`, whatever it was. A share of nothing is no share.
    pub(crate) fn set(&mut self, output: NodeId, owner: GnoblinCtx, sides: Sides) {
        if sides == [0; 4] {
            self.shares.remove(&(output, owner));
        } else {
            self.shares.insert((output, owner), sides);
        }
    }

    /// Takes away every share `owner` made, and returns the outputs that held one.
    pub(crate) fn drop_owner(&mut self, owner: GnoblinCtx) -> Vec<NodeId> {
        let mut outputs: Vec<NodeId> = self
            .shares
            .keys()
            .filter(|(_, one)| *one == owner)
            .map(|(output, _)| *output)
            .collect();
        outputs.dedup();
        for output in &outputs {
            self.shares.remove(&(*output, owner));
        }
        outputs
    }

    /// Takes away every share on `output`: the output is gone.
    pub(crate) fn drop_output(&mut self, output: NodeId) {
        self.shares.retain(|(one, _), _| *one != output);
    }

    /// What every plugin reserved on `output`, side by side. A sum past what an inset holds is the most it holds.
    pub(crate) fn total(&self, output: NodeId) -> Sides {
        let mut total = [0_u64; 4];
        for (_, sides) in self.shares.range((output, GnoblinCtx::MIN)..=(output, GnoblinCtx::MAX)) {
            for (sum, side) in total.iter_mut().zip(sides) {
                *sum += u64::from(*side);
            }
        }
        total.map(|sum| sum.min(u64::from(MOST)) as u32)
    }

    /// How many shares `owner` holds.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn held_by(&self, owner: GnoblinCtx) -> usize {
        self.shares.keys().filter(|(_, one)| *one == owner).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_plugins_on_one_edge_add_up_and_each_keeps_its_own() {
        let mut shares = Reservations::default();
        shares.set(7, 1, [30, 0, 0, 0]);
        shares.set(7, 2, [12, 0, 0, 0]);
        assert_eq!(shares.total(7), [42, 0, 0, 0]);
        shares.set(7, 1, [0, 0, 0, 0]);
        assert_eq!(
            shares.total(7),
            [12, 0, 0, 0],
            "the first one gave its strip back and only its own"
        );
    }

    #[test]
    fn a_plugin_that_reserves_again_replaces_its_share_instead_of_adding_to_it() {
        let mut shares = Reservations::default();
        shares.set(7, 1, [30, 0, 0, 0]);
        shares.set(7, 1, [0, 0, 0, 48]);
        assert_eq!(shares.total(7), [0, 0, 0, 48]);
        assert_eq!(shares.held_by(1), 1);
    }

    #[test]
    fn the_four_sides_add_up_independently() {
        let mut shares = Reservations::default();
        shares.set(7, 1, [30, 0, 0, 0]);
        shares.set(7, 2, [0, 0, 8, 48]);
        shares.set(7, 3, [0, 5, 8, 0]);
        assert_eq!(shares.total(7), [30, 5, 16, 48]);
    }

    #[test]
    fn outputs_do_not_share_reservations() {
        let mut shares = Reservations::default();
        shares.set(7, 1, [30, 0, 0, 0]);
        shares.set(8, 1, [0, 0, 20, 0]);
        assert_eq!(shares.total(7), [30, 0, 0, 0]);
        assert_eq!(shares.total(8), [0, 0, 20, 0]);
        assert_eq!(shares.total(9), [0; 4]);
        shares.drop_output(7);
        assert_eq!(shares.total(7), [0; 4]);
        assert_eq!(shares.total(8), [0, 0, 20, 0], "the other output keeps its own");
    }

    #[test]
    fn a_plugin_that_stops_gives_back_every_share_it_made_and_reports_the_outputs() {
        let mut shares = Reservations::default();
        shares.set(7, 1, [30, 0, 0, 0]);
        shares.set(8, 1, [0, 0, 20, 0]);
        shares.set(7, 2, [12, 0, 0, 0]);
        assert_eq!(shares.drop_owner(1), vec![7, 8]);
        assert_eq!(shares.total(7), [12, 0, 0, 0]);
        assert_eq!(shares.total(8), [0; 4]);
        assert!(
            shares.drop_owner(1).is_empty(),
            "a plugin with no share changes nothing"
        );
    }

    #[test]
    fn sums_past_what_an_inset_holds_are_the_most_it_holds() {
        let mut shares = Reservations::default();
        shares.set(7, 1, [MOST, 0, 0, 0]);
        shares.set(7, 2, [MOST, 0, 0, 0]);
        assert_eq!(shares.total(7), [MOST, 0, 0, 0]);
    }
}
