//! A `buffer` node, the picture a plugin rendered with its own UI library, takes input as any node does: the pointer
//! over it is the plugin's, in the buffer's logical coordinates and not its pixels, and once the plugin gives it the
//! seat's focus the keys are the buffer's, not a client's.

use gnoblin_wayland_testkit::session;

use gnoblin_backend::InputEvent;
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{DeviceId, NodeId, Point};
use gnoblin_wayland::TreeInput;
use session::plugin::Plugin;
use session::{BTN_LEFT, Client, Handle, Session};

/// The plugin's buffer.
const BUFFER: NodeId = NodeId::new(0x7101);

/// The evdev code of the `A` key.
const KEY_A: u32 = 30;

fn motion(session: &Handle, at: Point) {
    let output = session.windows().outputs().first().copied().expect("an output");
    session.control.inject_input(InputEvent::PointerMotion {
        device: DeviceId::VIRTUAL,
        output,
        position: at,
    });
}

fn input(session: &Handle, event: InputEvent) {
    session.control.inject_input(event);
}

/// A `pixels` value of `width` by `height` opaque pixels: the `GBUF` header with no damage, then the rows.
fn picture(width: u32, height: u32) -> Vec<u8> {
    let mut bytes: Vec<u8> = [u32::from_le_bytes(*b"GBUF"), width, height, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    bytes.resize(bytes.len() + width as usize * height as usize * 4, 255);
    bytes
}

#[test]
fn a_buffer_is_hit_in_its_logical_coordinates_and_hears_the_keys_once_it_has_the_seats_focus() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (keyboard, pointer) = client.seat_devices();
        assert!(keyboard.is_some() && pointer.is_some(), "the seat offers both");
        let _window = client.map_window("org.gnoblin.Under", "Under");
        let window = plugin.wait_window_node();
        plugin.write(
            window,
            &[
                ("x", TreeValue::Double(400.0)),
                ("y", TreeValue::Double(250.0)),
                ("width", TreeValue::Double(200.0)),
                ("height", TreeValue::Double(150.0)),
            ],
        );
        // A 40 by 20 buffer over the window, drawn from a picture of twice that.
        plugin.create(
            "buffer",
            BUFFER,
            None,
            &[
                ("x", TreeValue::Double(500.0)),
                ("y", TreeValue::Double(300.0)),
                ("width", TreeValue::Double(40.0)),
                ("height", TreeValue::Double(20.0)),
                ("pixels", TreeValue::Bytes(picture(80, 40))),
                ("label", TreeValue::Text("a menu".to_owned())),
            ],
        );

        motion(session, Point { x: 510, y: 305 });
        plugin.wait_input(BUFFER, "enter", 1);
        input(
            session,
            InputEvent::PointerButton {
                device: DeviceId::VIRTUAL,
                button: BTN_LEFT,
                pressed: true,
            },
        );
        plugin.wait_input(BUFFER, "press", 1);
        input(
            session,
            InputEvent::PointerButton {
                device: DeviceId::VIRTUAL,
                button: BTN_LEFT,
                pressed: false,
            },
        );
        plugin.wait_input(BUFFER, "release", 1);
        client.roundtrip();
        assert_eq!(
            plugin.inputs(BUFFER)[1],
            TreeInput::Press {
                x: 10.0,
                y: 5.0,
                button: BTN_LEFT
            },
            "the press is in the buffer's logical plane, not its pixels"
        );
        assert!(
            client.state.pointer_buttons.is_empty(),
            "the window under it got no button"
        );

        // The plugin gives its buffer the keyboard: the keys are the buffer's and the window's client hears none.
        let seat = plugin.wait_seat_node();
        plugin.write(seat, &[("focus", TreeValue::Node(Some(BUFFER)))]);
        plugin.wait_published(seat, "focus", &TreeValue::Node(Some(BUFFER)));
        for pressed in [true, false] {
            input(
                session,
                InputEvent::Key {
                    device: DeviceId::VIRTUAL,
                    keycode: KEY_A,
                    pressed,
                },
            );
        }
        plugin.wait_input(BUFFER, "key", 2);
        client.roundtrip();
        assert!(
            client.state.keys.is_empty(),
            "the client heard no key: {:?}",
            client.state.keys
        );
    });
}
