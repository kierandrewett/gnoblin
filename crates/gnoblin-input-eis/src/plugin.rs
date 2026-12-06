//! A plugin's input (`Seat.send_key`, `send_button`, `send_motion`, `send_axis`), injected through the same state
//! machine an EI client's input goes through.
//!
//! The plugin is one more sender context of the [`Service`], granted the keyboard, relative pointer motion, buttons and
//! scrolling: the compositor's answer to a plugin call is the consent, as a portal's grant is for a remote desktop
//! client. Each call is one request on that context's device followed by a frame, so every rule of the service holds
//! for it as it does for a remote client: a key or button code Linux does not define, a press of an edge already held
//! and two edges of one code in a frame are refused; a release of an edge that is not held is dropped. A refusal ends
//! the context after releasing what it held, and the next call opens a fresh one. [`PluginInput::Release`] (the plugin
//! went) releases every key and button it held, exactly once.
//!
//! The events leave as the [`InputEvent`]s the seat applies to every device, so the lock gate, grabs, claims and focus
//! run for them as they do for a keyboard and a mouse.

use gnoblin_backend::InputEvent;

use crate::log;
use crate::service::{Action, Caps, ContextId, DeviceId, EiRequest, Service};

/// What the plugin's context is granted: it types, moves the pointer by a distance, presses buttons and scrolls.
const PLUGIN_CAPS: Caps = Caps::KEYBOARD
    .union(Caps::POINTER)
    .union(Caps::BUTTON)
    .union(Caps::SCROLL);

/// One input the plugin sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PluginInput {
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
        dx: f32,
        /// Vertical movement, downward positive.
        dy: f32,
    },
    /// The wheel turned, in 1/120 of a step on each axis.
    Axis {
        /// Horizontal movement, to the right positive.
        horizontal: i32,
        /// Vertical movement, downward positive.
        vertical: i32,
    },
    /// The plugin went: release everything it holds.
    Release,
}

/// The plugin's context and its two devices, while the context is live.
#[derive(Clone, Copy, Debug)]
pub struct PluginLink {
    context: ContextId,
    pointer: DeviceId,
    keyboard: DeviceId,
}

impl PluginLink {
    /// Opens the plugin's context: granted, bound, with a pointer and a keyboard that are emulating.
    fn open(service: &mut Service) -> Option<Self> {
        let (context, _) = service.connect_granted(Some("plugin"), PLUGIN_CAPS);
        let mut pointer = None;
        let mut keyboard = None;
        for action in service.apply(
            context,
            EiRequest::Bind {
                capabilities: PLUGIN_CAPS,
            },
        ) {
            if let Action::Device {
                device, capabilities, ..
            } = action
            {
                if capabilities.contains(Caps::KEYBOARD) {
                    keyboard = Some(device);
                } else {
                    pointer = Some(device);
                }
            }
        }
        let (Some(pointer), Some(keyboard)) = (pointer, keyboard) else {
            log::warn!("the plugin's input context made no pointer or keyboard; its input is dropped");
            service.forget(context);
            return None;
        };
        for device in [pointer, keyboard] {
            service.apply(context, EiRequest::StartEmulating { device, sequence: 1 });
        }
        Some(Self {
            context,
            pointer,
            keyboard,
        })
    }
}

/// Applies one plugin input and returns the events it injects, in order. `link` is the plugin's context, opened on
/// the first input and after a refusal ended the last one, and closed by [`PluginInput::Release`].
pub fn plugin_input(service: &mut Service, link: &mut Option<PluginLink>, input: PluginInput) -> Vec<InputEvent> {
    if input == PluginInput::Release {
        let Some(open) = link.take() else {
            return Vec::new();
        };
        let events = injected(service.disconnect(open.context));
        service.forget(open.context);
        return events;
    }
    if link.is_none() {
        *link = PluginLink::open(service);
    }
    let Some(open) = *link else {
        return Vec::new();
    };
    let (device, request) = match input {
        PluginInput::Key { key, pressed } => (
            open.keyboard,
            EiRequest::Key {
                device: open.keyboard,
                key,
                pressed,
            },
        ),
        PluginInput::Button { button, pressed } => (
            open.pointer,
            EiRequest::Button {
                device: open.pointer,
                button,
                pressed,
            },
        ),
        PluginInput::Motion { dx, dy } => (
            open.pointer,
            EiRequest::RelativeMotion {
                device: open.pointer,
                dx,
                dy,
            },
        ),
        PluginInput::Axis { horizontal, vertical } => (
            open.pointer,
            EiRequest::ScrollDiscrete {
                device: open.pointer,
                dx: horizontal,
                dy: vertical,
            },
        ),
        PluginInput::Release => return Vec::new(),
    };
    let mut actions = service.apply(open.context, request);
    actions.extend(service.apply(open.context, EiRequest::Frame { device }));
    let ended = actions.iter().find_map(|action| match action {
        Action::End { ending } => Some(*ending),
        _ => None,
    });
    let events = injected(actions);
    if let Some(ending) = ended {
        // A refusal ended the context and released what it held; the next input opens a fresh one.
        log::warn!(?ending, ?input, "the plugin's input was refused");
        service.forget(open.context);
        *link = None;
    }
    events
}

/// The events among `actions`, in order.
fn injected(actions: Vec<Action>) -> Vec<InputEvent> {
    actions
        .into_iter()
        .filter_map(|action| match action {
            Action::Inject(injection) => Some(injection.into_event()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{Grant, Quota};

    fn service() -> Service {
        Service::new(Grant::pending(), Vec::new(), Quota::default())
    }

    fn key(key: u32, pressed: bool) -> PluginInput {
        PluginInput::Key { key, pressed }
    }

    #[test]
    fn a_key_a_button_a_motion_and_a_turn_of_the_wheel_reach_the_seat_as_device_events() {
        let (mut service, mut link) = (service(), None);
        let mut events = Vec::new();
        for input in [
            key(30, true),
            key(30, false),
            PluginInput::Button {
                button: 272,
                pressed: true,
            },
            PluginInput::Motion { dx: 5.0, dy: -3.0 },
            PluginInput::Axis {
                horizontal: 0,
                vertical: 120,
            },
        ] {
            events.extend(plugin_input(&mut service, &mut link, input));
        }
        let shape: Vec<String> = events
            .iter()
            .map(|event| match event {
                InputEvent::Key { keycode, pressed, .. } => format!("key {keycode} {pressed}"),
                InputEvent::PointerButton { button, pressed, .. } => format!("button {button} {pressed}"),
                InputEvent::PointerMotionRelative { dx, dy, .. } => format!("motion {dx} {dy}"),
                InputEvent::PointerAxis {
                    horizontal, vertical, ..
                } => format!("axis {horizontal} {vertical}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "key 30 true",
                "key 30 false",
                "button 272 true",
                "motion 5 -3",
                "axis 0 120"
            ]
        );
    }

    #[test]
    fn a_refused_input_releases_what_the_plugin_held_and_the_next_one_starts_afresh() {
        let (mut service, mut link) = (service(), None);
        assert_eq!(plugin_input(&mut service, &mut link, key(30, true)).len(), 1);
        // A press of a key that is already down is refused: the held key is released, and the context ends.
        let refused = plugin_input(&mut service, &mut link, key(30, true));
        assert!(
            matches!(
                refused.as_slice(),
                [InputEvent::Key {
                    keycode: 30,
                    pressed: false,
                    ..
                }]
            ),
            "{refused:?}"
        );
        assert!(link.is_none());
        // A code Linux does not define is refused too, with nothing to release.
        assert!(plugin_input(&mut service, &mut link, key(0x2000, true)).is_empty());
        let next = plugin_input(&mut service, &mut link, key(48, true));
        assert!(
            matches!(
                next.as_slice(),
                [InputEvent::Key {
                    keycode: 48,
                    pressed: true,
                    ..
                }]
            ),
            "{next:?}"
        );
    }

    #[test]
    fn a_plugin_that_goes_releases_every_key_and_button_it_held_once() {
        let (mut service, mut link) = (service(), None);
        plugin_input(&mut service, &mut link, key(30, true));
        plugin_input(
            &mut service,
            &mut link,
            PluginInput::Button {
                button: 272,
                pressed: true,
            },
        );
        let released = plugin_input(&mut service, &mut link, PluginInput::Release);
        assert_eq!(released.len(), 2, "{released:?}");
        assert!(
            released.iter().all(|event| matches!(
                event,
                InputEvent::Key { pressed: false, .. } | InputEvent::PointerButton { pressed: false, .. }
            )),
            "{released:?}"
        );
        assert!(plugin_input(&mut service, &mut link, PluginInput::Release).is_empty());
        // A release of a key that is not held is dropped, not delivered.
        assert!(plugin_input(&mut service, &mut link, key(30, false)).is_empty());
    }
}
