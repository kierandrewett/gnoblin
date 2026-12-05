//! What a client window under the pointer sends the plugin, and where a window the plugin holds is on the outputs.
//!
//! While the plugin host holds the tree the compositor does not focus or raise a window on a press: the press is an edge on
//! the window's node and the plugin's focus and raise policy follows it. The same ray still reaches the window's own
//! client as `wl_pointer` events. A window the plugin places is on an output as a window the compositor places is, so
//! its client hears `wl_surface.enter` and, when the plugin hides it, `wl_surface.leave`.

use gnoblin_wayland_testkit::session;

use gnoblin_backend::InputEvent;
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{DeviceId, NodeId, Point};
use gnoblin_wayland::TreeInput;
use session::plugin::Plugin;
use session::{BTN_LEFT, Client, Handle, Session};

/// Where the plugin puts the window: its node's rectangle is what the ray hits.
const PLACED: (f64, f64, f64, f64) = (100.0, 100.0, 200.0, 150.0);

/// A point inside the placed window and one outside it.
const INSIDE: Point = Point { x: 150, y: 140 };
const FURTHER_INSIDE: Point = Point { x: 160, y: 150 };
const OUTSIDE: Point = Point { x: 20, y: 20 };

/// Moves the pointer to a global position, as a device would.
fn motion(session: &Handle, at: Point) {
    let output = session.windows().outputs().first().copied().expect("an output");
    session.control.inject_input(InputEvent::PointerMotion {
        device: DeviceId::VIRTUAL,
        output,
        position: at,
    });
}

/// Presses or releases the left button where the pointer is.
fn button(session: &Handle, pressed: bool) {
    session.control.inject_input(InputEvent::PointerButton {
        device: DeviceId::VIRTUAL,
        button: BTN_LEFT,
        pressed,
    });
}

/// Puts the window's node at [`PLACED`], as the plugin's placement does.
fn place(plugin: &Plugin, node: NodeId) {
    place_at(plugin, node, PLACED);
}

/// Puts the window's node at `rect`, as the plugin's placement does.
fn place_at(plugin: &Plugin, node: NodeId, rect: (f64, f64, f64, f64)) {
    let (x, y, width, height) = rect;
    plugin.write(
        node,
        &[
            ("x", TreeValue::Double(x)),
            ("y", TreeValue::Double(y)),
            ("width", TreeValue::Double(width)),
            ("height", TreeValue::Double(height)),
        ],
    );
}

#[test]
fn a_client_window_under_the_pointer_sends_the_plugin_its_pointer_edges() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (_keyboard, pointer) = client.seat_devices();
        assert!(pointer.is_some(), "the seat offers a pointer");
        let _window = client.map_window("org.gnoblin.Edges", "Edges");
        let node = plugin.wait_window_node();
        place(&plugin, node);

        // A ray that misses the window sends it nothing.
        motion(session, OUTSIDE);
        client.roundtrip();
        assert!(
            plugin.inputs(node).is_empty(),
            "no edge for a ray that is off the window: {:?}",
            plugin.inputs(node)
        );

        // Entering the window is one edge, with the point in the node's own space.
        motion(session, INSIDE);
        plugin.wait_input(node, "enter", 1);
        client.wait_until("the pointer to enter the client's surface", |state| {
            state.pointer_enters >= 1
        });
        // Moving within the window is a motion, not a second enter.
        motion(session, FURTHER_INSIDE);
        plugin.wait_input(node, "motion", 1);
        button(session, true);
        plugin.wait_input(node, "press", 1);
        button(session, false);
        plugin.wait_input(node, "release", 1);
        // Leaving it is a leave.
        motion(session, OUTSIDE);
        plugin.wait_input(node, "leave", 1);
        client.wait_until("the pointer to leave the client's surface", |state| {
            state.pointer_leaves >= 1
        });

        let inputs = plugin.inputs(node);
        let names: Vec<&str> = inputs.iter().map(|input| input.name()).collect();
        assert_eq!(names, ["enter", "motion", "press", "release", "leave"], "{inputs:?}");
        let (left, top) = (PLACED.0, PLACED.1);
        let local = |at: Point| (f64::from(at.x) - left, f64::from(at.y) - top);
        let (x, y) = local(INSIDE);
        assert_eq!(
            inputs[0],
            TreeInput::Enter { x, y },
            "an enter at the point, in the node's space"
        );
        let (x, y) = local(FURTHER_INSIDE);
        assert_eq!(inputs[1], TreeInput::Motion { x, y });
        assert_eq!(inputs[2], TreeInput::Press { x, y, button: BTN_LEFT });
        assert_eq!(inputs[3], TreeInput::Release { x, y, button: BTN_LEFT });
    });
}

#[test]
fn a_press_on_a_client_window_is_the_plugins_to_answer_and_focuses_nothing_itself() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.gnoblin.Press", "Press");
        let node = plugin.wait_window_node();
        place(&plugin, node);

        motion(session, INSIDE);
        button(session, true);
        button(session, false);
        plugin.wait_input(node, "press", 1);
        plugin.wait_input(node, "release", 1);
        client.roundtrip();
        assert!(
            session.windows().windows().all(|window| !window.focused),
            "the compositor leaves focus to the plugin: {:#?}",
            session.windows()
        );
    });
}

#[test]
fn with_no_plugin_holding_the_tree_a_press_focuses_the_window_and_the_plugin_hears_nothing() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.gnoblin.Fallback", "Fallback");
        let geometry = session
            .wait_for(|observation| observation.only().is_some_and(|window| window.mapped))
            .only()
            .expect("the window")
            .geometry;
        let at = Point {
            x: geometry.x + geometry.width as i32 / 2,
            y: geometry.y + geometry.height as i32 / 2,
        };
        motion(session, at);
        button(session, true);
        button(session, false);
        session.wait_for(|observation| observation.only().is_some_and(|window| window.focused));
        client.roundtrip();
        assert_eq!(plugin.input_count(), 0, "a plugin that holds nothing is sent no edge");
    });
}

#[test]
fn a_new_window_is_on_the_output_while_a_plugin_holds_the_tree() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.gnoblin.Entered", "Entered");
        let node = plugin.wait_window_node();

        client.wait_until("wl_surface.enter for the new window", |state| state.surface_enters >= 1);
        assert_eq!(client.state.surface_leaves, 0, "a new window has not left an output");

        // A window the plugin minimises leaves the outputs, and comes back on them when it is shown.
        plugin.write(node, &[("minimised", TreeValue::Bool(true))]);
        client.wait_until("wl_surface.leave for the minimised window", |state| {
            state.surface_leaves >= 1
        });
        let entered = client.state.surface_enters;
        plugin.write(node, &[("minimised", TreeValue::Bool(false))]);
        client.wait_until("wl_surface.enter when the window is shown again", |state| {
            state.surface_enters > entered
        });
        session.wait_for(|observation| observation.only().is_some_and(|window| window.visible));
    });
}

/// A canvas the plugin puts under the window's node, as a frame's resize handle.
const HANDLE: NodeId = NodeId::new(0x7101);
/// A handle that is hidden from the pointer, as a frame's layers are.
const LAYER: NodeId = NodeId::new(0x7102);

#[test]
fn a_node_of_the_plugin_outside_the_window_geometry_takes_the_pointer_and_the_client_is_not_sent_it() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (_keyboard, pointer) = client.seat_devices();
        assert!(pointer.is_some(), "the seat offers a pointer");
        let _window = client.map_window("org.gnoblin.Handles", "Handles");
        let node = plugin.wait_window_node();
        place(&plugin, node);

        // A resize handle 6 pixels wide on the window's left, outside its geometry: a child of the window's node at a
        // negative x (a view with no source is a node like a canvas to the pointer). A layer over the whole window that
        // lets the pointer through, as a frame's overlay does.
        let canvas = |x: f64, y: f64, width: f64, height: f64| {
            [
                ("x", TreeValue::Double(x)),
                ("y", TreeValue::Double(y)),
                ("width", TreeValue::Double(width)),
                ("height", TreeValue::Double(height)),
            ]
        };
        plugin.create("view", HANDLE, Some(node), &canvas(-6.0, 0.0, 6.0, PLACED.3));
        plugin.create(
            "view",
            LAYER,
            Some(node),
            &canvas(-6.0, -6.0, PLACED.2 + 12.0, PLACED.3 + 12.0),
        );
        plugin.write(LAYER, &[("input", TreeValue::Bool(false))]);

        let on_handle = Point {
            x: PLACED.0 as i32 - 3,
            y: PLACED.1 as i32 + 50,
        };
        motion(session, on_handle);
        plugin.wait_input(HANDLE, "enter", 1);
        button(session, true);
        plugin.wait_input(HANDLE, "press", 1);
        button(session, false);
        plugin.wait_input(HANDLE, "release", 1);
        client.roundtrip();
        assert!(
            plugin.inputs(node).is_empty(),
            "the window is not the target: {:?}",
            plugin.inputs(node)
        );
        assert_eq!(
            client.state.pointer_enters, 0,
            "the client never saw the pointer: the handle is outside its geometry"
        );
        assert!(
            plugin.inputs(LAYER).is_empty(),
            "a layer with no input lets the pointer through and is not hit"
        );

        // Inside the geometry the layer is passed through and the window is the target again.
        motion(session, INSIDE);
        plugin.wait_input(node, "enter", 1);
        client.wait_until("the pointer to enter the client's surface", |state| {
            state.pointer_enters >= 1
        });
        assert!(plugin.inputs(LAYER).is_empty());
    });
}

#[test]
fn a_node_made_under_a_pointer_that_does_not_move_hears_it_enter_and_so_does_a_window_moved_under_it() {
    // A window's frame is made a frame or more after the window maps, and a pointer resting where its resize handle
    // landed never heard it: the handle's resize cursor showed only once the pointer moved again. A window the plugin
    // moved under a resting pointer was not entered either.
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (_keyboard, pointer) = client.seat_devices();
        assert!(pointer.is_some(), "the seat offers a pointer");
        let _window = client.map_window("org.gnoblin.Resting", "Resting");
        let node = plugin.wait_window_node();
        place(&plugin, node);
        client.roundtrip();

        // The pointer comes to rest left of the window, where nothing is yet.
        let resting = Point {
            x: PLACED.0 as i32 - 3,
            y: PLACED.1 as i32 + 50,
        };
        motion(session, resting);
        client.roundtrip();

        // The plugin makes a handle there, and the pointer does not move.
        plugin.create(
            "view",
            HANDLE,
            Some(node),
            &[
                ("x", TreeValue::Double(-6.0)),
                ("y", TreeValue::Double(0.0)),
                ("width", TreeValue::Double(6.0)),
                ("height", TreeValue::Double(PLACED.3)),
            ],
        );
        plugin.wait_input(HANDLE, "enter", 1);
        assert_eq!(
            client.state.pointer_enters, 0,
            "the handle is outside the client's geometry"
        );

        // The plugin moves the window under the resting pointer: the handle hears it leave, and the client's surface,
        // now under it, hears it enter.
        place_at(&plugin, node, (50.0, PLACED.1, PLACED.2, PLACED.3));
        plugin.wait_input(HANDLE, "leave", 1);
        client.wait_until("the pointer to enter the client's surface", |state| {
            state.pointer_enters >= 1
        });
    });
}

#[test]
fn a_press_on_a_plugin_node_holds_it_until_the_button_is_released_wherever_the_pointer_goes() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (_keyboard, pointer) = client.seat_devices();
        assert!(pointer.is_some(), "the seat offers a pointer");
        let _window = client.map_window("org.gnoblin.Grab", "Grab");
        let node = plugin.wait_window_node();
        place(&plugin, node);
        // The same handle: 6 pixels wide, on the window's left and outside its geometry.
        let (x, y) = (-6.0, 0.0);
        plugin.create(
            "view",
            HANDLE,
            Some(node),
            &[
                ("x", TreeValue::Double(x)),
                ("y", TreeValue::Double(y)),
                ("width", TreeValue::Double(6.0)),
                ("height", TreeValue::Double(PLACED.3)),
            ],
        );
        let on_handle = Point {
            x: PLACED.0 as i32 - 3,
            y: PLACED.1 as i32 + 50,
        };
        let local = |at: Point| (f64::from(at.x) - (PLACED.0 + x), f64::from(at.y) - (PLACED.1 + y));

        motion(session, on_handle);
        plugin.wait_input(HANDLE, "enter", 1);
        button(session, true);
        plugin.wait_input(HANDLE, "press", 1);
        // The pointer leaves the handle, over the desktop and then over the window. The handle hears both moves, in its
        // own space, and neither the window nor its client hears anything while the button is down.
        motion(session, OUTSIDE);
        plugin.wait_input(HANDLE, "motion", 1);
        motion(session, INSIDE);
        plugin.wait_input(HANDLE, "motion", 2);
        client.roundtrip();
        assert!(
            plugin.inputs(node).is_empty(),
            "the window hears nothing while the handle holds the pointer: {:?}",
            plugin.inputs(node)
        );
        assert_eq!(client.state.pointer_enters, 0, "and neither does its client");
        button(session, false);
        plugin.wait_input(HANDLE, "release", 1);
        // The release lets go, and the ray is given what it is over now: the window.
        plugin.wait_input(HANDLE, "leave", 1);
        plugin.wait_input(node, "enter", 1);
        client.wait_until("the pointer to enter the client's surface", |state| {
            state.pointer_enters >= 1
        });

        let inputs = plugin.inputs(HANDLE);
        let (px, py) = local(on_handle);
        let (ox, oy) = local(OUTSIDE);
        let (ix, iy) = local(INSIDE);
        assert_eq!(
            inputs,
            [
                TreeInput::Enter { x: px, y: py },
                TreeInput::Press {
                    x: px,
                    y: py,
                    button: BTN_LEFT
                },
                TreeInput::Motion { x: ox, y: oy },
                TreeInput::Motion { x: ix, y: iy },
                TreeInput::Release {
                    x: ix,
                    y: iy,
                    button: BTN_LEFT
                },
                TreeInput::Leave,
            ],
            "the handle's edges, with the points in its own space"
        );
    });
}

/// The red window's `Argb8888` bytes, and the colour the output shows for it.
const RED_BGRA: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
/// The blue window's bytes, and its colour on the output.
const BLUE_BGRA: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

#[test]
fn a_window_the_plugin_raises_is_drawn_over_the_other_and_takes_the_next_click() {
    // The failure this prevents (gnoblin-yk9u, the 2026-12-03 human-input run, C1b): a click raised the window's node
    // in the tree, and the pointer followed the tree, but the window's content was still drawn in the order the windows
    // mapped in. The raised window's frame covered the other's, the other's content covered the raised window's, and
    // the next click went to the window drawn underneath.
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let root = plugin.root();
        let mut lower_client = Client::connect(session.socket());
        let _lower = lower_client.map_solid_window("org.gnoblin.Lower", "Lower", (200, 150), RED_BGRA);
        let lower = plugin.wait_window_node();
        let mut upper_client = Client::connect(session.socket());
        let _upper = upper_client.map_solid_window("org.gnoblin.Upper", "Upper", (200, 150), BLUE_BGRA);
        let upper = plugin.wait_window_nodes(2)[1];
        place_at(&plugin, lower, (100.0, 100.0, 200.0, 150.0));
        place_at(&plugin, upper, (200.0, 150.0, 200.0, 150.0));
        // The plugin stacks the windows as they mapped: the upper one is drawn over the lower where they overlap.
        plugin.stack(root, &[lower, upper]);
        let overlap = Point { x: 250, y: 200 };
        session.wait_for_pixel(overlap.x, overlap.y, BLUE);

        // A click on the part of the lower window nothing covers reaches the plugin, whose policy raises the window.
        motion(session, Point { x: 130, y: 130 });
        button(session, true);
        button(session, false);
        plugin.wait_input(lower, "press", 1);
        plugin.stack(root, &[lower]);
        session.wait_for_pixel(overlap.x, overlap.y, RED);

        // The window drawn on top is the one the next click reaches, there and nowhere else.
        lower_client.wait_until("the first click's press and release", |state| {
            state.pointer_buttons.len() >= 2
        });
        motion(session, overlap);
        button(session, true);
        button(session, false);
        lower_client.wait_until("the click on the overlap to reach the raised window", |state| {
            state.pointer_buttons.len() >= 4
        });
        upper_client.roundtrip();
        assert_eq!(
            upper_client.state.pointer_buttons,
            Vec::<(u32, bool)>::new(),
            "the window under the raised one is sent no button"
        );
        plugin.wait_input(lower, "press", 2);
        assert!(
            plugin.inputs(upper).iter().all(|input| input.name() != "press"),
            "{:?}",
            plugin.inputs(upper)
        );
    });
}
