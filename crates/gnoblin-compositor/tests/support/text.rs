//! A Wayland client's text field: a `zwp_text_input_v3` that a test enables and moves the caret of, and what the compositor
//! typed into it.

use std::thread;
use std::time::{Duration, Instant};

use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{self, ZwpTextInputV3};

use super::{App, Client, TIMEOUT};

impl Dispatch<ZwpTextInputManagerV3, ()> for App {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: zwp_text_input_manager_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTextInputV3, ()> for App {
    fn event(
        app: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => app.text_enters += 1,
            zwp_text_input_v3::Event::Leave { .. } => app.text_leaves += 1,
            zwp_text_input_v3::Event::CommitString { text: Some(text) } => app.text_strings.push(text),
            zwp_text_input_v3::Event::Done { serial } => app.text_dones.push(serial),
            _ => {}
        }
    }
}

/// One text input of a client.
pub struct TextField {
    input: ZwpTextInputV3,
}

impl Client {
    /// Makes a text input on the first seat.
    pub fn text_field(&mut self) -> TextField {
        let manager = self
            .text_input_manager
            .clone()
            .expect("the session advertises zwp_text_input_manager_v3");
        let input = manager.get_text_input(&self.seat, &self.qh, ());
        self.roundtrip();
        TextField { input }
    }

    /// Reads events until `done` holds of what the client received, or fails.
    #[track_caller]
    pub fn wait_text(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.roundtrip();
            if done(&self.app) {
                return;
            }
            assert!(Instant::now() < deadline, "the client never saw {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// What the compositor typed into this client's text input.
    pub fn text_strings(&self) -> &[String] {
        &self.app.text_strings
    }

    /// The serial of each `done` the client received.
    pub fn text_dones(&self) -> &[u32] {
        &self.app.text_dones
    }

    /// How many times the client's text inputs heard `enter`.
    pub fn text_enters(&self) -> u32 {
        self.app.text_enters
    }
}

impl TextField {
    /// Enables the text input, with its caret at `caret` (`x`, `y`, `width`, `height` in the surface) when given, in one
    /// commit.
    pub fn enable(&self, client: &mut Client, caret: Option<(i32, i32, i32, i32)>) {
        self.input.enable();
        if let Some((x, y, width, height)) = caret {
            self.input.set_cursor_rectangle(x, y, width, height);
        }
        self.input.commit();
        client.roundtrip();
    }

    /// Moves the caret of an enabled text input, in one commit.
    pub fn move_caret(&self, client: &mut Client, caret: (i32, i32, i32, i32)) {
        self.input.set_cursor_rectangle(caret.0, caret.1, caret.2, caret.3);
        self.input.commit();
        client.roundtrip();
    }

    /// Disables the text input.
    pub fn disable(&self, client: &mut Client) {
        self.input.disable();
        self.input.commit();
        client.roundtrip();
    }
}
