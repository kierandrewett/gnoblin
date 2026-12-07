//! Hot corners and screen edges: a plugin claims a corner or an edge of the outputs (`Seat.claim_region`) and hears, on
//! the `chord` signal, a `press` once the pointer has come into it and rested there for the claim's dwell and a `release`
//! when it leaves.
//!
//! The pointer is in a region when it is within one logical pixel of that border of the output it is on, so a region
//! is on every output; an edge two outputs share is crossed as the pointer passes and only fires if the pointer rests
//! there for the dwell. The pointer has to come into the region while it can fire: a claim made while the pointer is
//! already there (the pointer starts at the top-left corner of the layout, and a plugin claims again when it reloads), or
//! a region the pointer is in while the session is locked or the plugin grabs the pointer, waits for the pointer to leave
//! and come back. So a corner that opened a plugin's grab does not fire again when that grab ends with the pointer still
//! in it. A claim takes nothing from anyone: the pointer still moves and the client under it still hears the motion.
//! Nothing fires while the session is not unlocked or while the plugin grabs the pointer, and a region that fired is
//! released as soon as either begins.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;
use gnoblin_types::NodeId;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::log;
use crate::state::State;
use crate::tree_frame::{ChordEvent, ChordState};

/// The longest dwell a claim may ask for: a region that needs the pointer to rest longer than this is not a hot corner.
const MAX_DWELL_MS: i64 = 10_000;

/// A border of an output, or the corner where two meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Region {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Region {
    /// Every region, by its written name.
    const NAMES: [(&'static str, Region); 8] = [
        ("top", Region::Top),
        ("bottom", Region::Bottom),
        ("left", Region::Left),
        ("right", Region::Right),
        ("top-left", Region::TopLeft),
        ("top-right", Region::TopRight),
        ("bottom-left", Region::BottomLeft),
        ("bottom-right", Region::BottomRight),
    ];

    /// The region a claim's text names, exactly as written.
    pub(crate) fn named(text: &str) -> Option<Region> {
        Self::NAMES
            .iter()
            .find(|(name, _)| *name == text)
            .map(|(_, region)| *region)
    }

    /// The region's written name.
    pub(crate) fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(_, region)| *region == self)
            .map_or("", |(name, _)| *name)
    }

    /// Whether the pointer at `(x, y)` is in the region of the output whose rectangle is `(left, top, right, bottom)`:
    /// within one logical pixel of each border the region names.
    pub(crate) fn contains(self, (left, top, right, bottom): (f64, f64, f64, f64), x: f64, y: f64) -> bool {
        let at_left = x < left + 1.0;
        let at_right = x >= right - 1.0;
        let at_top = y < top + 1.0;
        let at_bottom = y >= bottom - 1.0;
        match self {
            Region::Top => at_top,
            Region::Bottom => at_bottom,
            Region::Left => at_left,
            Region::Right => at_right,
            Region::TopLeft => at_top && at_left,
            Region::TopRight => at_top && at_right,
            Region::BottomLeft => at_bottom && at_left,
            Region::BottomRight => at_bottom && at_right,
        }
    }
}

/// One region claim: whose it is, what it names, and how long the pointer has rested in it.
#[derive(Debug)]
struct RegionClaim {
    region: Region,
    dwell: Duration,
    /// When the pointer came into the region, while it stays there.
    entered: Option<Instant>,
    /// Whether the pointer has been outside the region since the claim was made, and since it was last in the region while the
    /// region could not fire: only then does coming into it count.
    away: bool,
    /// Whether the owner was told of the press and not yet of the release.
    fired: bool,
}

/// The region claims the plugin holds, by the seat node and the id it allocated, and the timer that ends a dwell.
#[derive(Debug, Default)]
pub(crate) struct HotRegions {
    claims: BTreeMap<(NodeId, i64), RegionClaim>,
    /// Whether a timer is armed and has not fired.
    armed: bool,
}

impl HotRegions {
    /// Forgets the claim `id` made on `node`, as `unclaim` does, without telling its owner anything.
    pub(crate) fn unclaim(&mut self, node: NodeId, id: i64) {
        self.claims.remove(&(node, id));
    }

    /// Forgets the claims made on the seats `released` names.
    pub(crate) fn release_where(&mut self, released: impl Fn(NodeId) -> bool) {
        self.claims.retain(|(node, _), _| !released(*node));
    }
}

impl State {
    /// Applies one seat `claim_region` call: the region is the call's text and the dwell, in milliseconds, its second
    /// argument. A region name or dwell the seat refuses is logged and the claim is not made. A claim of an id already held
    /// as a region replaces it.
    pub(crate) fn claim_region(&mut self, call: &TreeCall, id: i64) {
        let Some(region) = Region::named(call.text.expose()) else {
            log::warn!(
                area = "claim",
                claim = id,
                "a seat region claim names no corner or edge (top, bottom, left, right, top-left, top-right, bottom-left, \
                 bottom-right)"
            );
            return;
        };
        let dwell_ms = call.args.get(1).copied().unwrap_or(0);
        if !(0..=MAX_DWELL_MS).contains(&dwell_ms) {
            log::warn!(
                area = "claim",
                claim = id,
                dwell_ms,
                "a seat region claim's dwell is not 0 to {MAX_DWELL_MS} ms"
            );
            return;
        }
        self.hot_regions.claims.insert(
            (call.node, id),
            RegionClaim {
                region,
                dwell: Duration::from_millis(dwell_ms.unsigned_abs()),
                entered: None,
                away: false,
                fired: false,
            },
        );
        self.follow_hot_regions();
    }

    /// Follows the pointer through the claimed regions: a claim whose region the pointer came into and has rested in for its
    /// dwell is pressed, one the pointer left is released, and a timer is armed for the next dwell to end.
    pub(crate) fn follow_hot_regions(&mut self) {
        if self.hot_regions.claims.is_empty() {
            return;
        }
        let now = Instant::now();
        let position = self.pointer_position;
        let open = self.lock.state() == LockState::Unlocked && !self.pointer_grabbed();
        let bounds = self
            .output_under(position)
            .and_then(|output| self.output_rect(output))
            .map(|rect| {
                (
                    f64::from(rect.x),
                    f64::from(rect.y),
                    rect.right() as f64,
                    rect.bottom() as f64,
                )
            });
        let mut told = Vec::new();
        let mut next: Option<Instant> = None;
        for (&(node, id), claim) in &mut self.hot_regions.claims {
            let here = bounds.is_some_and(|bounds| claim.region.contains(bounds, position.x, position.y));
            if !here {
                claim.away = true;
            } else if !open {
                claim.away = false;
            }
            if !(open && here && claim.away) {
                claim.entered = None;
                if std::mem::take(&mut claim.fired) {
                    told.push((node, id, claim.region, ChordState::Release));
                }
                continue;
            }
            let entered = *claim.entered.get_or_insert(now);
            if claim.fired {
                continue;
            }
            let due = entered + claim.dwell;
            if due <= now {
                claim.fired = true;
                told.push((node, id, claim.region, ChordState::Press));
            } else {
                next = Some(next.map_or(due, |next| next.min(due)));
            }
        }
        for (node, id, region, state) in told {
            self.tree.chord(
                node,
                ChordEvent {
                    id,
                    chord: region.name().to_owned(),
                    state,
                },
            );
        }
        if let Some(due) = next {
            self.arm_hot_region_wake(due.saturating_duration_since(now));
        }
    }

    /// Arms a one-shot timer that follows the regions again when the earliest dwell ends, unless one is armed already.
    fn arm_hot_region_wake(&mut self, wait: Duration) {
        if self.hot_regions.armed {
            return;
        }
        let Some(handle) = self.loop_handle.clone() else {
            return;
        };
        self.hot_regions.armed = true;
        let inserted = handle.insert_source(
            Timer::from_duration(wait.max(Duration::from_millis(1))),
            |_, (), state: &mut State| {
                state.hot_regions.armed = false;
                state.follow_hot_regions();
                TimeoutAction::Drop
            },
        );
        if let Err(error) = inserted {
            log::warn!(area = "claim", ?error, "the timer for a hot corner could not be armed");
            self.hot_regions.armed = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Region;

    const OUTPUT: (f64, f64, f64, f64) = (0.0, 0.0, 1280.0, 720.0);

    #[test]
    fn a_region_is_the_last_pixel_at_its_borders() {
        assert!(Region::TopLeft.contains(OUTPUT, 0.0, 0.0));
        assert!(Region::TopLeft.contains(OUTPUT, 0.9, 0.5));
        assert!(!Region::TopLeft.contains(OUTPUT, 1.0, 0.0), "one pixel in is out");
        assert!(
            !Region::TopLeft.contains(OUTPUT, 0.0, 300.0),
            "the left edge is not the corner"
        );
        assert!(Region::Left.contains(OUTPUT, 0.0, 300.0));
        assert!(Region::BottomRight.contains(OUTPUT, 1279.5, 719.0));
        assert!(!Region::BottomRight.contains(OUTPUT, 1278.9, 719.0));
        assert!(Region::Right.contains(OUTPUT, 1279.0, 10.0));
        assert!(Region::Bottom.contains(OUTPUT, 640.0, 719.2));
        assert!(Region::Top.contains(OUTPUT, 640.0, 0.0));
        assert!(!Region::Top.contains(OUTPUT, 640.0, 1.0));
    }

    #[test]
    fn a_region_is_named_exactly() {
        for name in [
            "top",
            "bottom",
            "left",
            "right",
            "top-left",
            "top-right",
            "bottom-left",
            "bottom-right",
        ] {
            assert_eq!(Region::named(name).map(Region::name), Some(name));
        }
        assert_eq!(Region::named("Top-Left"), None);
        assert_eq!(Region::named("topleft"), None);
        assert_eq!(Region::named(""), None);
    }
}
