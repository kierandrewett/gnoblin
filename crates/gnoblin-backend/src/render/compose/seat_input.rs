//! The main seat's input state the plugin reads and writes: the grab it holds and the cursor it shows.
//!
//! A move out of `compose.rs`: these are methods of [`Composer`] and read its fields. The compositor owns the grab
//! (`gnoblin-wayland`'s `seat_grab`); what lives here is the part that is the tree's: the read-only `grabbed` value the
//! compositor publishes, and the `cursor_*` values a plugin writes and the compositor reads each frame.

use super::*;

/// The cursor a plugin asks for on the main seat: what it wrote in the seat's `cursor_*` values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginCursor {
    /// The named theme cursor, or empty for none.
    pub shape: String,
    /// The encoded image, or empty for none.
    pub image: Vec<u8>,
    /// The image's hotspot, in image pixels.
    pub hotspot: (i64, i64),
    /// Whether the plugin hides the cursor.
    pub hidden: bool,
}

impl PluginCursor {
    /// Whether the plugin has no say in the cursor: the client's cursor shows.
    #[must_use]
    pub fn is_unset(&self) -> bool {
        !self.hidden && self.image.is_empty() && self.shape.is_empty()
    }
}

/// The seat values that make up a [`PluginCursor`], with the value each has when the plugin has no say.
const CURSOR_KEYS: [(&str, TreeValue); 5] = [
    (member::seat::CURSOR_SHAPE, TreeValue::Text(String::new())),
    (member::seat::CURSOR_IMAGE, TreeValue::Bytes(Vec::new())),
    (member::seat::CURSOR_HOTSPOT_X, TreeValue::Int(0)),
    (member::seat::CURSOR_HOTSPOT_Y, TreeValue::Int(0)),
    (member::seat::CURSOR_HIDDEN, TreeValue::Bool(false)),
];

impl Composer {
    /// The main seat node, once it exists.
    #[must_use]
    pub fn main_seat_node(&self) -> Option<NodeId> {
        self.main_seat
    }

    /// Whether `node` is a node of the plugin's own that can hold an input grab: one the plugin made and still has, that
    /// is not a window.
    #[must_use]
    pub fn is_plugin_node(&self, node: NodeId) -> bool {
        self.scene
            .node(node)
            .is_some_and(|entry| entry.owner() == gnoblin_render::Actor::Plugin)
            && self.window_of_node(node).is_none()
    }

    /// Whether `node` is part of the plugin's lock screen while the plugin has it up: the `lock` node is `engaged` and
    /// `node` is one of its descendants. The one place a node of the plugin may take input while the session is locked.
    #[must_use]
    pub fn lock_screen_holds(&self, node: NodeId) -> bool {
        self.lock_ui_engaged() && self.under_lock_node(node)
    }

    /// Publishes the scope of the input grab the plugin holds, or empty for none. Only a change is published.
    pub fn publish_main_seat_grab(&mut self, scope: &str) {
        let Some(seat) = self.main_seat else {
            return;
        };
        // A seat nobody wrote a grab on reads as the empty scope already.
        if self.scene.text(seat, member::seat::GRABBED).unwrap_or("") == scope {
            return;
        }
        self.write(seat, member::seat::GRABBED, TreeValue::Text(scope.to_owned()));
    }

    /// Publishes whether the window with the keyboard has an enabled text input and, if it told where its caret is,
    /// the caret's rectangle `[x, y, width, height]` in the layout's logical pixels. Only a change is published.
    pub fn publish_main_seat_text_input(&mut self, enabled: bool, caret: Option<[f64; 4]>) {
        let Some(seat) = self.main_seat else {
            return;
        };
        let [x, y, width, height] = caret.unwrap_or([0.0; 4]);
        for (key, value) in [
            (member::seat::TEXT_INPUT, TreeValue::Bool(enabled)),
            (member::seat::CARET, TreeValue::Bool(caret.is_some())),
            (member::seat::CARET_X, TreeValue::Double(x)),
            (member::seat::CARET_Y, TreeValue::Double(y)),
            (member::seat::CARET_WIDTH, TreeValue::Double(width)),
            (member::seat::CARET_HEIGHT, TreeValue::Double(height)),
        ] {
            // A seat nobody wrote a value on reads as the schema's default, which is every value's off state.
            let off = matches!(value, TreeValue::Bool(false)) || matches!(value, TreeValue::Double(v) if v == 0.0);
            if off && self.scene.value(seat, key).is_none() {
                continue;
            }
            self.write(seat, key, value);
        }
    }

    /// What the plugin asked the cursor to be, read from the main seat's `cursor_*` values. Nothing set reads as
    /// [`PluginCursor::is_unset`], and so does a seat that does not exist.
    #[must_use]
    pub fn main_seat_cursor(&self) -> PluginCursor {
        let Some(seat) = self.main_seat else {
            return PluginCursor::default();
        };
        let number = |key: &str| match self.scene.value(seat, key) {
            Some(TreeValue::Int(value)) => *value,
            _ => 0,
        };
        PluginCursor {
            shape: self
                .scene
                .text(seat, member::seat::CURSOR_SHAPE)
                .unwrap_or("")
                .to_owned(),
            image: match self.scene.value(seat, member::seat::CURSOR_IMAGE) {
                Some(TreeValue::Bytes(bytes)) => bytes.clone(),
                _ => Vec::new(),
            },
            hotspot: (
                number(member::seat::CURSOR_HOTSPOT_X),
                number(member::seat::CURSOR_HOTSPOT_Y),
            ),
            hidden: matches!(
                self.scene.value(seat, member::seat::CURSOR_HIDDEN),
                Some(TreeValue::Bool(true))
            ),
        }
    }

    /// Whether the main seat's `cursor_*` values still say what `cursor` records, compared where they stand so a frame
    /// with nothing new copies no image.
    #[must_use]
    pub fn main_seat_cursor_is(&self, cursor: &PluginCursor) -> bool {
        let Some(seat) = self.main_seat else {
            return cursor.is_unset();
        };
        let image_is = match self.scene.value(seat, member::seat::CURSOR_IMAGE) {
            Some(TreeValue::Bytes(bytes)) => *bytes == cursor.image,
            _ => cursor.image.is_empty(),
        };
        let number = |key: &str| match self.scene.value(seat, key) {
            Some(TreeValue::Int(value)) => *value,
            _ => 0,
        };
        image_is
            && self.scene.text(seat, member::seat::CURSOR_SHAPE).unwrap_or("") == cursor.shape
            && (
                number(member::seat::CURSOR_HOTSPOT_X),
                number(member::seat::CURSOR_HOTSPOT_Y),
            ) == cursor.hotspot
            && matches!(
                self.scene.value(seat, member::seat::CURSOR_HIDDEN),
                Some(TreeValue::Bool(true))
            ) == cursor.hidden
    }

    /// Gives the cursor back to the client under the pointer: clears every `cursor_*` value the plugin wrote on the main
    /// seat. Published like any other change, so the next plugin starts from a seat nobody set a cursor on. The plugin
    /// that wrote them no longer holds the tree, and no plugin is left to take the cursor back from an invisible one.
    pub fn release_plugin_cursor(&mut self) {
        let Some(seat) = self.main_seat else {
            return;
        };
        for (key, default) in CURSOR_KEYS {
            // Only what the plugin wrote goes back: a value nobody wrote reads as its default already.
            if self.scene.value(seat, key).is_some() {
                self.write(seat, key, default);
            }
        }
    }
}
