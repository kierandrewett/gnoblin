//! A plugin's input filter sees what reaches the seat besides keys, buttons and motion: a device joining and leaving, a touchpad's
//! gesture samples and a virtual pointer's scroll frames.
//!
//! The conversions to the ABI are tested in `gnoblin-core-impl` and the table's rules in `gnoblin-wayland`; this drives the session's
//! own input paths. The headless backend delivers the device and the gesture as the hardware backend would, and a real client's
//! `zwlr_virtual_pointer_v1` sends a finger scroll, which the compositor routes apart from the backend's wheel events.

mod support;

use std::sync::{Arc, Mutex, PoisonError};

use gnoblin_backend::{DeviceInfo, DeviceKind, InputEvent, RawTouchpadKind, RawTouchpadPhase, RawTouchpadSample};
use gnoblin_compositor::OutputTap;
use gnoblin_compositor::plugin_hooks::{AxisSource, HookOwner, HookedInput, InputFilter, PluginHooks, Verdict};
use gnoblin_types::DeviceId;
use support::{Session, private_directory, wait_for};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_pointer, wl_registry};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1};

/// Every event the filter saw, in order.
type Seen = Arc<Mutex<Vec<HookedInput>>>;

/// A filter that records what it is given and passes it on.
struct Recorder(Seen);

impl InputFilter for Recorder {
    fn filter(&self, event: &mut HookedInput, _: u64, _: &mut Vec<HookedInput>) -> Verdict {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
        Verdict::Pass
    }
}

/// Waits until the filter saw an event `matches` accepts.
#[track_caller]
fn wait_seen(seen: &Seen, what: &str, matches: impl Fn(&HookedInput) -> bool) {
    wait_for(what, || {
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(&matches)
            .then_some(())
    });
}

struct Client;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
        _: zwlr_virtual_pointer_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
        _: zwlr_virtual_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[test]
fn an_input_filter_sees_devices_joining_and_leaving_gesture_samples_and_a_virtual_pointers_scroll_frames() {
    let hooks = PluginHooks::new();
    let seen: Seen = Arc::default();
    let owner = HookOwner {
        generation: 1,
        plugin: "recorder".to_owned(),
        rank: 0,
        active: true,
    };
    hooks.add_input(&owner, 0, Box::new(Recorder(Arc::clone(&seen))));
    let tap = OutputTap::new();
    let sockets = private_directory();
    let privileged = sockets.path().join("privileged.sock");
    let (_session, _ends) = Session::start_privileged_configured(&[], {
        let (tap, hooks, privileged) = (tap.clone(), hooks.clone(), privileged.clone());
        move |config| {
            config.output_tap = Some(tap);
            config.wayland.hooks = hooks;
            config.wayland.privileged_socket_path = Some(privileged);
        }
    });

    // A touchpad joins, swipes with three fingers and leaves.
    let pad = DeviceId::new(31);
    wait_for("the session serves", || {
        tap.push_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(pad, "Test Touchpad", DeviceKind::Touchpad),
        })
        .then_some(())
    });
    for (phase, dx) in [
        (RawTouchpadPhase::Begin, 0.0),
        (RawTouchpadPhase::Update, 12.0),
        (RawTouchpadPhase::End, 0.0),
    ] {
        assert!(tap.push_input(InputEvent::Touchpad(RawTouchpadSample {
            device: pad,
            phase,
            kind: RawTouchpadKind::Swipe,
            fingers: 3,
            dx,
            dy: 0.0,
            scale: 1.0,
            angle: 0.0,
        })));
    }
    assert!(tap.push_input(InputEvent::DeviceRemoved { id: pad }));
    wait_seen(
        &seen,
        "the filter sees the touchpad join",
        |event| matches!(event, HookedInput::Event(InputEvent::DeviceAdded { device }) if device.id == pad && device.name == "Test Touchpad"),
    );
    wait_seen(&seen, "the filter sees the swipe move", |event| {
        matches!(
            event,
            HookedInput::Event(InputEvent::Touchpad(sample))
                if sample.phase == RawTouchpadPhase::Update && sample.fingers == 3 && sample.dx == 12.0
        )
    });
    wait_seen(
        &seen,
        "the filter sees the touchpad leave",
        |event| matches!(event, HookedInput::Event(InputEvent::DeviceRemoved { id }) if *id == pad),
    );
    let order: Vec<&'static str> = seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(|event| match event {
            HookedInput::Event(InputEvent::DeviceAdded { .. }) => Some("added"),
            HookedInput::Event(InputEvent::Touchpad(_)) => Some("gesture"),
            HookedInput::Event(InputEvent::DeviceRemoved { .. }) => Some("removed"),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        ["added", "gesture", "gesture", "gesture", "removed"],
        "in the order the device made them"
    );

    // A finger scroll of a virtual pointer, which states a source and a stop, is a scroll frame of its own.
    let connection =
        Connection::from_socket(std::os::unix::net::UnixStream::connect(&privileged).expect("the privileged socket"))
            .expect("a client connection");
    let (globals, mut queue) = registry_queue_init::<Client>(&connection).expect("the global list");
    let qh = queue.handle();
    let manager: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 1..=2, ())
        .expect("the privileged socket offers zwlr_virtual_pointer_manager_v1");
    let pointer = manager.create_virtual_pointer(None, &qh, ());
    pointer.axis_source(wl_pointer::AxisSource::Finger);
    pointer.axis(10, wl_pointer::Axis::VerticalScroll, 9.5);
    pointer.frame();
    pointer.axis_source(wl_pointer::AxisSource::Finger);
    pointer.axis_stop(20, wl_pointer::Axis::VerticalScroll);
    pointer.frame();
    queue.roundtrip(&mut Client).expect("the scroll is delivered");
    wait_seen(&seen, "the filter sees the finger scroll", |event| {
        matches!(
            event,
            HookedInput::Scroll(frame)
                if frame.source == AxisSource::Finger && frame.vertical.is_some_and(|axis| axis.pixels == 9.5 && !axis.stop)
        )
    });
    wait_seen(&seen, "the filter sees the scroll stop", |event| {
        matches!(
            event,
            HookedInput::Scroll(frame) if frame.vertical.is_some_and(|axis| axis.stop)
        )
    });
}
