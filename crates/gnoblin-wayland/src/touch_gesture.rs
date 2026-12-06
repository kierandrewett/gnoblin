//! Touchscreen gestures a plugin claimed (`Seat.claim_touch_gesture`): a swipe or pinch of 2 to 5 touch points, and for
//! a swipe the edge of the screen it started at.
//!
//! Nothing is recognised while no plugin claims a touchscreen gesture: touch points go to clients as they always did.
//! While one does, every stream of touch points (from the first point going down to the last lifting) is also fed to
//! the contact recogniser of [`gnoblin_input::gesture`], in the output-local logical pixels of the output the first
//! point went down on, so a swipe that starts within [`EDGE_BAND`] of that output's border is an edge swipe. Points
//! reach their clients until the recogniser begins a gesture a claim takes: then every client's points are cancelled
//! (`wl_touch.cancel`), the holder hears the gesture on the `gesture` signal from its begin to its end, and every touch
//! event after that is withheld from clients until the last point of the stream lifts. A gesture no claim takes leaves
//! the points with their clients.
//!
//! The backend reports one point at a time, and the recogniser judges a hardware frame of contacts at once (one finger
//! of a two-finger swipe moving before the other would look like a pinch). A frame is rebuilt here: the moves of
//! different points are gathered until a point moves a second time, and a point going down or lifting closes the frame.

use std::collections::BTreeSet;

use gnoblin_backend::TouchPhase;
use gnoblin_input::{
    ClaimRoute, Contact, ContactPhase, EdgeBand, GestureClaims, GestureConfig, GestureDelivery, GestureEvent,
    GestureKind, GestureLock, GesturePhase, Recogniser,
};
use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;
use gnoblin_types::{Edge, NodeId, Rect, Tick};

use crate::log;
use crate::state::State;

/// How close to its output's border, in logical pixels, a swipe's points must start for it to be an edge swipe.
pub(crate) const EDGE_BAND: f64 = 48.0;

/// The touchscreen gestures the plugin claimed, the touch points down now, and the stream being recognised.
#[derive(Debug, Default)]
pub(crate) struct TouchGestures {
    claims: GestureClaims,
    /// Every slot down now, recognised or not, so a stream starts only when the screen is clear.
    down: BTreeSet<u32>,
    stream: Option<TouchStream>,
}

/// The points from the first going down to the last lifting, while a claim exists.
#[derive(Debug)]
struct TouchStream {
    recogniser: Recogniser,
    /// The top-left of the output the first point went down on: contacts are fed relative to it.
    origin: (f64, f64),
    /// Moves of this frame not yet fed.
    pending: Vec<Contact>,
    /// Whether a claim took the stream: the clients' points were cancelled and the rest is withheld.
    taken: bool,
}

impl TouchStream {
    fn new(output: Rect) -> Self {
        let config = GestureConfig {
            edge: Some(EdgeBand {
                width: f64::from(output.width),
                height: f64::from(output.height),
                band: EDGE_BAND,
            }),
            ..GestureConfig::default()
        };
        Self {
            recogniser: Recogniser::new(config),
            origin: (f64::from(output.x), f64::from(output.y)),
            pending: Vec::new(),
            taken: false,
        }
    }

    /// Feeds the gathered frame, if it has anything.
    fn flush(&mut self, tick: Tick) -> Option<GestureEvent> {
        if self.pending.is_empty() {
            return None;
        }
        let frame = std::mem::take(&mut self.pending);
        self.recogniser.feed(tick, &frame)
    }

    /// Adds one point's event to the frame and returns the events of the frames it closed, in order.
    fn feed(&mut self, tick: Tick, contact: Contact) -> Vec<GestureEvent> {
        let mut events = Vec::new();
        if contact.phase == ContactPhase::Cancel {
            self.pending.clear();
            events.extend(self.recogniser.feed(tick, &[contact]));
            return events;
        }
        if self.pending.iter().any(|pending| pending.slot == contact.slot) {
            events.extend(self.flush(tick));
        }
        self.pending.push(contact);
        if contact.phase != ContactPhase::Update {
            events.extend(self.flush(tick));
        }
        events
    }
}

impl TouchGestures {
    /// Drops every claim whose holder `released` names, and withholds the gesture one of them was delivering.
    pub(crate) fn release_where(&mut self, released: impl Fn(NodeId) -> bool) {
        let holders: Vec<u64> = self
            .claims
            .claims()
            .iter()
            .map(|claim| claim.holder)
            .filter(|holder| released(NodeId::new(*holder)))
            .collect();
        self.claims.release(&holders);
    }

    /// Gives up the claim `id` of `holder`, if it is a touchscreen gesture claim.
    pub(crate) fn unclaim(&mut self, holder: NodeId, id: i64) {
        self.claims.unclaim(holder.get(), id);
    }
}

/// The edge a claim's text names.
fn edge_named(name: &str) -> Option<Edge> {
    match name {
        "left" => Some(Edge::Left),
        "right" => Some(Edge::Right),
        "top" => Some(Edge::Top),
        "bottom" => Some(Edge::Bottom),
        _ => None,
    }
}

impl State {
    /// Applies one seat `claim_touch_gesture` call: the call's text is the kind (`swipe` or `pinch`), behind an edge
    /// and a line feed for a swipe that must start at that edge, and the finger count is the second argument. A kind,
    /// edge or count the table refuses, or a gesture another claim takes from the same edge, is logged and the claim is
    /// not made.
    pub(crate) fn claim_touch_gesture(&mut self, call: &TreeCall, id: i64) {
        let text = call.text.expose();
        let (edge, kind) = match text.split_once('\n') {
            Some((edge, kind)) => (Some(edge), kind),
            None => (None, text),
        };
        let edge = match edge {
            None => None,
            Some(name) => {
                let Some(edge) = edge_named(name) else {
                    log::warn!(
                        area = "claim",
                        claim = id,
                        "a seat touch gesture claim names an edge that is not left, right, top or bottom"
                    );
                    return;
                };
                Some(edge)
            }
        };
        let kind = match kind {
            "swipe" => GestureKind::Swipe,
            "pinch" => GestureKind::Pinch,
            _ => {
                log::warn!(
                    area = "claim",
                    claim = id,
                    "a seat touch gesture claim names a kind that is not swipe or pinch"
                );
                return;
            }
        };
        if edge.is_some() && kind == GestureKind::Pinch {
            log::warn!(
                area = "claim",
                claim = id,
                "a seat touch gesture claim names an edge for a pinch; only a swipe starts at an edge"
            );
            return;
        }
        let fingers = call.args.get(1).copied().unwrap_or(0);
        if let Err(error) = self
            .touch_gestures
            .claims
            .claim_touch(call.node.get(), id, kind, fingers, edge)
        {
            log::warn!(
                area = "claim",
                claim = id,
                "a seat touch gesture claim was refused: {error}"
            );
        }
    }

    /// Follows one touch event, at `location` in global logical coordinates on the output `output`, through the claimed
    /// touchscreen gestures, and returns whether it is withheld from clients: true from the begin of a gesture a claim
    /// took until the last point of its stream lifts.
    pub(crate) fn route_touch_gesture(
        &mut self,
        output: Rect,
        slot: u32,
        location: (f64, f64),
        phase: TouchPhase,
    ) -> bool {
        let lock = if self.lock.state() == LockState::Unlocked {
            GestureLock::Unlocked
        } else {
            GestureLock::Locked
        };
        let tick = self.clock;
        let gestures = &mut self.touch_gestures;
        let clear = gestures.down.is_empty();
        match phase {
            TouchPhase::Down => {
                gestures.down.insert(slot);
            }
            TouchPhase::Up => {
                gestures.down.remove(&slot);
            }
            // A cancel ends every point of the device.
            TouchPhase::Cancel => gestures.down.clear(),
            TouchPhase::Motion => {}
        }
        if clear && phase == TouchPhase::Down && !gestures.claims.claims().is_empty() {
            gestures.stream = Some(TouchStream::new(output));
        }
        let Some(stream) = gestures.stream.as_mut() else {
            return false;
        };
        let deliveries: Vec<GestureDelivery> = match u8::try_from(slot) {
            Ok(contact_slot) => {
                let contact = Contact {
                    slot: contact_slot,
                    phase: match phase {
                        TouchPhase::Down => ContactPhase::Begin,
                        TouchPhase::Motion => ContactPhase::Update,
                        TouchPhase::Up => ContactPhase::End,
                        TouchPhase::Cancel => ContactPhase::Cancel,
                    },
                    x: location.0 - stream.origin.0,
                    y: location.1 - stream.origin.1,
                };
                stream
                    .feed(tick, contact)
                    .iter()
                    .filter_map(|event| match gestures.claims.observe(event, lock) {
                        ClaimRoute::Deliver(delivery) => Some(delivery),
                        ClaimRoute::Withheld | ClaimRoute::Unclaimed => None,
                    })
                    .collect()
            }
            // The recogniser numbers contacts in a byte; a slot past it is not part of any gesture.
            Err(_) => Vec::new(),
        };
        let was_taken = stream.taken;
        stream.taken |= deliveries.iter().any(|delivery| delivery.phase == GesturePhase::Begin);
        let withheld = stream.taken;
        if gestures.down.is_empty() {
            gestures.stream = None;
        }
        if withheld && !was_taken {
            // The clients had the points until now; the gesture is the plugin's from here.
            self.cancel_touches();
        }
        for delivery in deliveries {
            self.tree.gesture(NodeId::new(delivery.holder), delivery);
        }
        withheld
    }
}
