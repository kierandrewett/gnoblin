//! The plugin's input: `Seat.send_key`, `send_button`, `send_motion` and `send_axis`.
//!
//! A call goes to the composition root's EIS endpoint (the [`SeatInjector`] the session was built with), which holds it
//! to the rules every EI client's input meets (a code Linux does not define, a press of an edge already held and a
//! repeated edge in one frame are refused) and hands the events back through the same [`crate::InputSink`] a remote
//! desktop client's input takes. The events then meet the seat as a device's do: the lock gate, the plugin's input
//! hooks, grabs, claims, bindings and focus. Nothing is injected while the session is not unlocked, so a plugin cannot
//! type into a lock screen, and a plugin that goes has every key and button it held released.

use std::sync::Arc;

use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;

use crate::log;
use crate::state::State;

/// One input a plugin sends through the seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatInjection {
    /// A key, by its Linux code (`KEY_A` is 30), went down or up.
    Key {
        /// The Linux key code.
        key: u32,
        /// Whether it is now held.
        pressed: bool,
    },
    /// A pointer button, by its Linux code (`BTN_LEFT` is 272), went down or up.
    Button {
        /// The Linux button code.
        button: u32,
        /// Whether it is now held.
        pressed: bool,
    },
    /// The pointer moved by a distance in logical pixels.
    Motion {
        /// Horizontal movement, to the right positive.
        dx: i32,
        /// Vertical movement, downward positive.
        dy: i32,
    },
    /// The wheel turned, in 1/120 of a step on each axis.
    Axis {
        /// Horizontal movement, to the right positive.
        horizontal: i32,
        /// Vertical movement, downward positive.
        vertical: i32,
    },
    /// The plugin went: release every key and button it holds.
    Release,
}

/// Where the plugin's input goes: a closure the composition root gives the session, which returns `false` when nothing
/// could take the input.
#[derive(Clone)]
pub struct SeatInjector(Arc<dyn Fn(SeatInjection) -> bool + Send + Sync>);

impl SeatInjector {
    /// An injector that hands each input to `inject`.
    pub fn new(inject: impl Fn(SeatInjection) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(inject))
    }

    fn inject(&self, injection: SeatInjection) -> bool {
        (self.0)(injection)
    }
}

impl std::fmt::Debug for SeatInjector {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SeatInjector").finish_non_exhaustive()
    }
}

/// The input a `send_*` call names, or why it names none.
fn injection_of(call: &TreeCall) -> Result<SeatInjection, &'static str> {
    let arg = |index: usize| call.args.get(index).copied().ok_or("the call is missing an argument");
    let code = |index: usize| arg(index).and_then(|raw| u32::try_from(raw).map_err(|_| "a code is out of range"));
    let distance =
        |index: usize| arg(index).and_then(|raw| i32::try_from(raw).map_err(|_| "a distance is out of range"));
    Ok(match call.method.as_str() {
        "send_key" => SeatInjection::Key {
            key: code(0)?,
            pressed: arg(1)? != 0,
        },
        "send_button" => SeatInjection::Button {
            button: code(0)?,
            pressed: arg(1)? != 0,
        },
        "send_motion" => SeatInjection::Motion {
            dx: distance(0)?,
            dy: distance(1)?,
        },
        "send_axis" => SeatInjection::Axis {
            horizontal: distance(0)?,
            vertical: distance(1)?,
        },
        _ => return Err("not a send call"),
    })
}

impl State {
    /// Applies one seat `send_key`, `send_button`, `send_motion` or `send_axis` call: on the main seat, from the plugin
    /// host, while the session is unlocked, the input goes to the EIS endpoint; anything else is refused and logged.
    pub(crate) fn send_seat_input(&mut self, call: &TreeCall) {
        let refusal = if self.composer.main_seat_node() != Some(call.node) {
            Some("not the main seat")
        } else if !self.composer.holder_attached() {
            Some("no plugin host holds the tree")
        } else if self.lock.state() != LockState::Unlocked {
            Some("the session is locked")
        } else {
            None
        };
        if let Some(reason) = refusal {
            log::warn!(area = "inject", method = %call.method, reason = reason, "a seat input call is refused");
            return;
        }
        let injection = match injection_of(call) {
            Ok(injection) => injection,
            Err(reason) => {
                log::warn!(area = "inject", method = %call.method, reason = reason, "a seat input call is refused");
                return;
            }
        };
        let taken = self
            .seat_injector
            .as_ref()
            .is_some_and(|injector| injector.inject(injection));
        if !taken {
            log::warn!(
                area = "inject",
                method = %call.method,
                "a seat input call is refused: the session serves no EIS endpoint to inject through"
            );
        }
    }

    /// Releases every key and button the plugin's input holds, because the plugin went.
    pub(crate) fn release_seat_input(&mut self) {
        if let Some(injector) = &self.seat_injector {
            injector.inject(SeatInjection::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_secret::SecretText;
    use gnoblin_types::NodeId;

    fn call(method: &str, args: Vec<i64>) -> TreeCall {
        TreeCall {
            node: NodeId::new(1),
            method: method.to_owned(),
            args,
            text: SecretText::default(),
            token: 1,
        }
    }

    #[test]
    fn each_send_call_names_one_input_and_a_bad_argument_names_none() {
        assert_eq!(
            injection_of(&call("send_key", vec![30, 1])),
            Ok(SeatInjection::Key { key: 30, pressed: true })
        );
        assert_eq!(
            injection_of(&call("send_button", vec![272, 0])),
            Ok(SeatInjection::Button {
                button: 272,
                pressed: false
            })
        );
        assert_eq!(
            injection_of(&call("send_motion", vec![5, -3])),
            Ok(SeatInjection::Motion { dx: 5, dy: -3 })
        );
        assert_eq!(
            injection_of(&call("send_axis", vec![0, 120])),
            Ok(SeatInjection::Axis {
                horizontal: 0,
                vertical: 120
            })
        );
        assert!(injection_of(&call("send_key", vec![-1, 1])).is_err());
        assert!(injection_of(&call("send_motion", vec![i64::MAX, 0])).is_err());
        assert!(injection_of(&call("send_key", vec![30])).is_err());
    }
}
