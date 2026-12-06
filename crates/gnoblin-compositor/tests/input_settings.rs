//! A document the runtime commits reaches the session's input devices, and so do the per-device entries a plugin sets.
//!
//! The pure rules and the libinput calls are tested where they live; this drives the part between them with a real
//! session: the runtime's privileged connection commits a document, the compositor's commit path hands the `input`
//! section to the backend, and the headless backend records what each virtual device was given. A document that no
//! longer names a setting puts the device back, which is what a reload after deleting a line of `config.kdl` must do.
//! A per-device entry set on the `input_devices` object is laid over the section for the devices it names, and it goes
//! with the connection that set it.

mod support;

use gnoblin_backend::input_settings::Setting;
use gnoblin_backend::{DeviceInfo, DeviceKind, InputEvent};
use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;
use gnoblin_compositor::OutputTap;
use gnoblin_model::{Fields, Filter, ObjectId, OperationOutcome, TypeKey, Value};
use gnoblin_types::{DeviceId, ErrorCode};
use support::{Session, wait_for};

/// The runtime's connection to `ends`.
fn runtime(ends: &mut Vec<(String, std::os::unix::net::UnixStream)>) -> Client<UnixTransport> {
    let (_, stream) = ends.pop().expect("the runtime's end");
    Client::connect(
        UnixTransport::from_stream(stream).expect("a transport"),
        gnoblin_compositor::version(),
    )
    .expect("the handshake")
}

/// Waits until `device` holds exactly `expected`.
#[track_caller]
fn wait_for_settings(tap: &OutputTap, device: DeviceId, expected: &[Setting]) {
    wait_for(&format!("device {device} holds {expected:?}"), || {
        (tap.device_settings(device).as_deref() == Some(expected)).then_some(())
    });
}

#[test]
fn a_committed_document_configures_the_devices_and_a_removed_line_puts_them_back() {
    let tap = OutputTap::new();
    let (_session, mut ends) = Session::start_privileged_configured(&["plugin-host"], {
        let tap = tap.clone();
        move |config| config.output_tap = Some(tap)
    });
    let mut runtime = runtime(&mut ends);

    let mouse = DeviceId::new(21);
    let touchpad = DeviceId::new(22);
    wait_for("the session serves", || {
        tap.push_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(mouse, "mouse", DeviceKind::Mouse),
        })
        .then_some(())
    });
    assert!(tap.push_input(InputEvent::DeviceAdded {
        device: DeviceInfo::new(touchpad, "touchpad", DeviceKind::Touchpad),
    }));
    wait_for_settings(&tap, mouse, &[]);
    wait_for_settings(&tap, touchpad, &[]);

    runtime
        .commit_config(br#"{"input":{"mouse":{"speed":0.5},"touchpad":{"tap-to-click":true}}}"#)
        .expect("the runtime commits");
    wait_for_settings(&tap, mouse, &[Setting::Speed(0.5)]);
    wait_for_settings(&tap, touchpad, &[Setting::TapToClick(true)]);

    // The next document drops the mouse's line and keeps the touchpad's.
    runtime
        .commit_config(br#"{"input":{"touchpad":{"tap-to-click":true}}}"#)
        .expect("the runtime commits again");
    wait_for_settings(&tap, mouse, &[]);
    wait_for_settings(&tap, touchpad, &[Setting::TapToClick(true)]);

    // And a document with no `input` section at all puts every device back.
    runtime
        .commit_config(br#"{}"#)
        .expect("the runtime commits an empty document");
    wait_for_settings(&tap, touchpad, &[]);
}

/// A connection of the session owner's, with the `input_devices` object's identity.
fn input_devices(session: &Session) -> (Client<UnixTransport>, ObjectId) {
    let mut client = Client::connect(
        UnixTransport::connect(session.socket()).expect("the session is listening"),
        gnoblin_compositor::version(),
    )
    .expect("the session accepts this build");
    let snapshot = client.subscribe(Filter::All).expect("the snapshot");
    let object = snapshot
        .objects()
        .iter()
        .find(|view| view.ty() == &TypeKey::gnoblin("input_devices"))
        .map(|view| view.id())
        .expect("the input_devices object");
    (client, object)
}

/// Calls `method` of the `input_devices` object and waits for its outcome.
fn call(
    client: &mut Client<UnixTransport>,
    object: ObjectId,
    method: &str,
    arguments: &[(&str, &str)],
) -> OperationOutcome {
    let arguments: Fields = arguments
        .iter()
        .map(|(name, value)| ((*name).to_owned(), Value::Text((*value).to_owned())))
        .collect();
    let operation = client.call(object, method, &arguments).expect("the call is served");
    client.await_operation(operation).expect("the completion")
}

#[test]
fn a_per_device_entry_reaches_the_devices_it_names_and_goes_with_its_connection() {
    let tap = OutputTap::new();
    let (session, mut ends) = Session::start_privileged_configured(&["plugin-host"], {
        let tap = tap.clone();
        move |config| config.output_tap = Some(tap)
    });
    let mut runtime = runtime(&mut ends);

    let master = DeviceId::new(31);
    let numbered = DeviceId::new(32);
    let other = DeviceId::new(33);
    wait_for("the session serves", || {
        tap.push_input(InputEvent::DeviceAdded {
            device: DeviceInfo::new(master, "Logitech MX Master 3", DeviceKind::Mouse),
        })
        .then_some(())
    });
    let mut by_number = DeviceInfo::new(numbered, "USB Optical Mouse", DeviceKind::Mouse);
    by_number.vendor = 0x046d;
    by_number.product = 0xc077;
    assert!(tap.push_input(InputEvent::DeviceAdded { device: by_number }));
    assert!(tap.push_input(InputEvent::DeviceAdded {
        device: DeviceInfo::new(other, "Another Mouse", DeviceKind::Mouse),
    }));
    runtime
        .commit_config(br#"{"input":{"mouse":{"speed":0.5}}}"#)
        .expect("the runtime commits");
    for device in [master, numbered, other] {
        wait_for_settings(&tap, device, &[Setting::Speed(0.5)]);
    }

    let (mut plugin, object) = input_devices(&session);
    let set = |plugin: &mut Client<UnixTransport>, device: &str, settings: &str| {
        call(
            plugin,
            object,
            "set",
            &[("owner", "input-devices#1"), ("device", device), ("settings", settings)],
        )
    };
    assert!(
        set(
            &mut plugin,
            "Logitech MX Master 3",
            r#"{"mouse":{"natural-scroll":true}}"#
        )
        .is_done()
    );
    assert!(set(&mut plugin, "046d:c077", r#"{"mouse":{"speed":-0.5}}"#).is_done());
    wait_for_settings(&tap, master, &[Setting::Speed(0.5), Setting::NaturalScroll(true)]);
    wait_for_settings(&tap, numbered, &[Setting::Speed(-0.5)]);
    wait_for_settings(&tap, other, &[Setting::Speed(0.5)]);

    // A setting the document would refuse is refused here too, and changes nothing.
    assert_eq!(
        set(&mut plugin, "Another Mouse", r#"{"mouse":{"speed":3}}"#),
        OperationOutcome::Failed(ErrorCode::from_static("invalid-device-settings"))
    );

    // A device that arrives later gets its entry at once.
    let late = DeviceId::new(34);
    assert!(tap.push_input(InputEvent::DeviceAdded {
        device: DeviceInfo::new(late, "Logitech MX Master 3", DeviceKind::Mouse),
    }));
    wait_for_settings(&tap, late, &[Setting::Speed(0.5), Setting::NaturalScroll(true)]);

    // Taking an entry back puts its devices back to the kind's settings.
    assert!(
        call(
            &mut plugin,
            object,
            "clear",
            &[("owner", "input-devices#1"), ("device", "046d:c077")]
        )
        .is_done()
    );
    wait_for_settings(&tap, numbered, &[Setting::Speed(0.5)]);

    // And the connection's end takes back what it still held.
    drop(plugin);
    for device in [master, numbered, other, late] {
        wait_for_settings(&tap, device, &[Setting::Speed(0.5)]);
    }
}
