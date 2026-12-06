//! Touchpad gestures: the gestures a plugin has claimed, and the routing of libinput's gesture samples to them.
//!
//! A sample is turned into the router's gesture events by [`gnoblin_input::touchpad`]. A gesture a plugin claimed goes to
//! that plugin from its begin to its end, and to nothing else; a gesture nobody claimed is dropped. The compositor runs no
//! command of its own for a gesture: the bundled plugin `touchpad-gestures` claims the gestures of its `config.kdl` block and
//! runs their commands. Nothing here reads a device: the caller passes the tick, the lock state and the sample.

use crate::log;
use crate::state::State;
use gnoblin_backend::{RawTouchpadKind, RawTouchpadPhase, RawTouchpadSample};
use gnoblin_input::ClaimRoute;
use gnoblin_input::DeviceSelector;
use gnoblin_input::GestureClaims;
use gnoblin_input::GestureDelivery;
use gnoblin_input::GestureKind;
use gnoblin_input::GestureLock;
use gnoblin_input::touchpad::{
    TouchpadKind as InputKind, TouchpadPhase as InputPhase, TouchpadSample as InputSample, TouchpadStream,
};
use gnoblin_render::transaction::TreeCall;
use gnoblin_types::Tick;

/// What the touchpad router did with one sample.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TouchpadRoute {
    /// A claimed gesture advanced: tell its holder.
    Claimed(GestureDelivery),
    /// The sample went nowhere: logged and dropped here.
    Dropped,
}

/// The gestures a plugin claimed and the one gesture in flight.
#[derive(Debug, Default)]
pub(crate) struct TouchpadGestures {
    stream: TouchpadStream,
    claims: GestureClaims,
}

impl TouchpadGestures {
    /// The gestures a plugin has claimed.
    pub(crate) fn claims_mut(&mut self) -> &mut GestureClaims {
        &mut self.claims
    }

    /// Drops every claim whose holder `released` names, and withholds the gesture one of them was delivering.
    pub(crate) fn release_where(&mut self, released: impl Fn(u64) -> bool) {
        let holders: Vec<u64> = self
            .claims
            .claims()
            .iter()
            .map(|claim| claim.holder)
            .filter(|holder| released(*holder))
            .collect();
        self.claims.release(&holders);
    }

    /// Routes one libinput sample from a device the compositor has no name for, so no claim scoped to a
    /// device takes it. See [`TouchpadGestures::route_from`].
    #[cfg(test)]
    pub(crate) fn route(&mut self, tick: Tick, lock: GestureLock, sample: RawTouchpadSample) -> TouchpadRoute {
        self.route_from(tick, lock, None, sample)
    }

    /// Routes one libinput sample from the device that reports `device`. A claimed gesture is delivered to its holder; every
    /// other outcome is logged here and dropped. A claim scoped to that device takes the gesture before a claim for every
    /// device does.
    pub(crate) fn route_from(
        &mut self,
        tick: Tick,
        lock: GestureLock,
        device: Option<&str>,
        sample: RawTouchpadSample,
    ) -> TouchpadRoute {
        let Some(event) = self.stream.feed(tick, input_sample(sample)) else {
            log::debug!(
                area = "touchpad",
                kind = ?sample.kind,
                phase = ?sample.phase,
                "a touchpad sample was dropped: it has no gesture kind, or no gesture was begun"
            );
            return TouchpadRoute::Dropped;
        };
        match self.claims.observe_from(&event, lock, device) {
            ClaimRoute::Deliver(delivery) => TouchpadRoute::Claimed(delivery),
            ClaimRoute::Withheld => {
                log::debug!(
                    area = "touchpad",
                    "a claimed gesture's holder is gone or the session is locked; the sample was withheld"
                );
                TouchpadRoute::Dropped
            }
            ClaimRoute::Unclaimed => {
                log::debug!(
                    area = "touchpad",
                    kind = ?sample.kind,
                    fingers = sample.fingers,
                    "no plugin claims this touchpad gesture; it was dropped"
                );
                TouchpadRoute::Dropped
            }
        }
    }
}

impl State {
    /// Applies one seat `claim_gesture` call: the claim's kind is the call's text, behind a device selector and a
    /// line feed when the claim is scoped to one device, and its finger count the second argument. A kind,
    /// selector or count the table refuses, or a gesture another claim takes for the same device, is logged and
    /// the claim is not made, as a chord that does not parse.
    pub(crate) fn claim_gesture(&mut self, call: &TreeCall, id: i64) {
        let (selector, subject) = crate::devices::split_selector(call.text.expose());
        let device = match selector.map(DeviceSelector::new).transpose() {
            Ok(device) => device,
            Err(error) => {
                log::warn!(area = "claim", claim = id, %error, "a seat gesture claim's device selector is refused");
                return;
            }
        };
        let Some(kind) = GestureKind::from_name(subject) else {
            log::warn!(
                area = "claim",
                claim = id,
                "a seat gesture claim names a kind that is not swipe, pinch or hold"
            );
            return;
        };
        let fingers = call.args.get(1).copied().unwrap_or(0);
        if let Err(error) = self
            .touchpad_gestures
            .claims_mut()
            .claim_for(call.node.get(), id, kind, fingers, device)
        {
            log::warn!(area = "claim", claim = id, "a seat gesture claim was refused: {error}");
        }
    }
}

/// The backend's sample in the adapter's own units.
fn input_sample(sample: RawTouchpadSample) -> InputSample {
    InputSample {
        fingers: sample.fingers,
        phase: match sample.phase {
            RawTouchpadPhase::Begin => InputPhase::Begin,
            RawTouchpadPhase::Update => InputPhase::Update,
            RawTouchpadPhase::End => InputPhase::End,
            RawTouchpadPhase::Cancel => InputPhase::Cancel,
        },
        kind: match sample.kind {
            RawTouchpadKind::Swipe => InputKind::Swipe,
            RawTouchpadKind::Pinch => InputKind::Pinch,
            RawTouchpadKind::Hold => InputKind::Hold,
        },
        dx: sample.dx,
        dy: sample.dy,
        scale: sample.scale,
        angle: sample.angle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_input::GesturePhase::{Begin, Cancel, End, Update};

    fn sample(fingers: u8, phase: RawTouchpadPhase, kind: RawTouchpadKind, dx: f64, scale: f64) -> RawTouchpadSample {
        RawTouchpadSample {
            device: gnoblin_types::DeviceId::new(1),
            phase,
            kind,
            fingers,
            dx,
            dy: 0.0,
            scale,
            angle: 0.0,
        }
    }

    /// Feeds a swipe of `fingers` fingers moving right, then its end, and returns every routing.
    fn swipe_routes(routes: &mut TouchpadGestures, fingers: u8, lock: GestureLock, cancel: bool) -> Vec<TouchpadRoute> {
        let mut out = vec![routes.route(
            Tick::new(1),
            lock,
            sample(fingers, RawTouchpadPhase::Begin, RawTouchpadKind::Swipe, 0.0, 1.0),
        )];
        for tick in 2..6 {
            out.push(routes.route(
                Tick::new(tick),
                lock,
                sample(fingers, RawTouchpadPhase::Update, RawTouchpadKind::Swipe, 120.0, 1.0),
            ));
        }
        let phase = if cancel {
            RawTouchpadPhase::Cancel
        } else {
            RawTouchpadPhase::End
        };
        out.push(routes.route(
            Tick::new(9),
            lock,
            sample(fingers, phase, RawTouchpadKind::Swipe, 0.0, 1.0),
        ));
        out
    }

    /// The deliveries in a run of routings, as `(phase, dx)`.
    fn deliveries(routed: &[TouchpadRoute]) -> Vec<(gnoblin_input::GesturePhase, f64)> {
        routed
            .iter()
            .filter_map(|routed| match routed {
                TouchpadRoute::Claimed(delivery) => Some((delivery.phase, delivery.dx)),
                TouchpadRoute::Dropped => None,
            })
            .collect()
    }

    fn claim_swipe(routes: &mut TouchpadGestures, id: i64, fingers: i64) {
        routes
            .claims_mut()
            .claim(7, id, GestureKind::Swipe, fingers)
            .expect("the claim is accepted");
    }

    #[test]
    fn a_claimed_swipe_is_delivered_to_its_holder_with_its_movement_since_the_begin() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 3);
        let routed = swipe_routes(&mut routes, 3, GestureLock::Unlocked, false);
        assert_eq!(
            deliveries(&routed),
            [
                (Begin, 0.0),
                (Update, 120.0),
                (Update, 240.0),
                (Update, 360.0),
                (Update, 480.0),
                (End, 480.0)
            ]
        );
    }

    #[test]
    fn a_cancelled_swipe_reaches_its_holder_as_a_cancel() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 3);
        let routed = swipe_routes(&mut routes, 3, GestureLock::Unlocked, true);
        assert_eq!(deliveries(&routed).last().map(|(phase, _)| *phase), Some(Cancel));
    }

    #[test]
    fn a_gesture_nobody_claims_is_dropped() {
        let mut routes = TouchpadGestures::default();
        let routed = swipe_routes(&mut routes, 3, GestureLock::Unlocked, false);
        assert!(
            routed.iter().all(|routed| *routed == TouchpadRoute::Dropped),
            "{routed:?}"
        );
    }

    #[test]
    fn a_claim_of_four_fingers_takes_no_three_finger_swipe() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 4);
        assert!(deliveries(&swipe_routes(&mut routes, 3, GestureLock::Unlocked, false)).is_empty());
        assert_eq!(
            deliveries(&swipe_routes(&mut routes, 4, GestureLock::Unlocked, false)).len(),
            6
        );
    }

    #[test]
    fn a_hold_is_dropped() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 3);
        let hold = sample(3, RawTouchpadPhase::Begin, RawTouchpadKind::Hold, 0.0, 1.0);
        assert_eq!(
            routes.route(Tick::new(1), GestureLock::Unlocked, hold),
            TouchpadRoute::Dropped
        );
    }

    #[test]
    fn a_claimed_gesture_while_locked_is_delivered_to_nobody() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 3);
        let routed = swipe_routes(&mut routes, 3, GestureLock::Locked, false);
        assert!(
            routed.iter().all(|routed| *routed == TouchpadRoute::Dropped),
            "{routed:?}"
        );
    }

    #[test]
    fn a_lock_mid_gesture_cancels_the_holders_gesture() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 3);
        routes.route(
            Tick::new(1),
            GestureLock::Unlocked,
            sample(3, RawTouchpadPhase::Begin, RawTouchpadKind::Swipe, 0.0, 1.0),
        );
        let locked = routes.route(
            Tick::new(2),
            GestureLock::Locked,
            sample(3, RawTouchpadPhase::Update, RawTouchpadKind::Swipe, 50.0, 1.0),
        );
        assert!(matches!(locked, TouchpadRoute::Claimed(delivery) if delivery.phase == Cancel));
        let end = routes.route(
            Tick::new(3),
            GestureLock::Locked,
            sample(3, RawTouchpadPhase::End, RawTouchpadKind::Swipe, 0.0, 1.0),
        );
        assert_eq!(end, TouchpadRoute::Dropped);
    }

    #[test]
    fn a_holder_that_goes_away_mid_gesture_drops_the_rest() {
        let mut routes = TouchpadGestures::default();
        claim_swipe(&mut routes, 1, 3);
        routes.route(
            Tick::new(1),
            GestureLock::Unlocked,
            sample(3, RawTouchpadPhase::Begin, RawTouchpadKind::Swipe, 0.0, 1.0),
        );
        assert_eq!(routes.claims_mut().release(&[7]), 1);
        for (tick, phase) in [(2, RawTouchpadPhase::Update), (3, RawTouchpadPhase::End)] {
            let routed = routes.route(
                Tick::new(tick),
                GestureLock::Unlocked,
                sample(3, phase, RawTouchpadKind::Swipe, 120.0, 1.0),
            );
            assert_eq!(routed, TouchpadRoute::Dropped);
        }
        // The next gesture is nobody's claim and goes nowhere.
        assert!(deliveries(&swipe_routes(&mut routes, 3, GestureLock::Unlocked, false)).is_empty());
    }
}
