//! The icon a client gives its drag and drop (`wl_data_device.start_drag`): the client's own surface, composited at the
//! pointer or the touch point that drags.
//!
//! Gnoblin draws no drag icon of its own. A client that names an icon draws it into a surface of the `dnd_icon` role, and
//! the session composites that surface over the frame, below the cursor, where the drag is: the drag point plus the
//! offset the client committed (`wl_surface.offset`, or the `x`, `y` of an older client's `attach`), summed over its
//! commits. A drag with no icon shows nothing but the cursor.
//!
//! The icon has no tree node (the tree's `surface` schema: a drag icon is the compositor's), so no plugin places, hides or
//! picks it, and the pointer never finds it: the drag's grab looks for its target under the icon. The composer keeps only
//! its rectangle, to damage where it was and is ([`gnoblin_backend::render::compose::Composer::set_drag_icon`]). Its
//! client is answered its frame callbacks with the frame that shows it, as a window's is.
//!
//! Only the icon's own surface is drawn; a subsurface of it is not.
//!
//! # Failure modes
//!
//! 1. **The icon is not drawn, or not where the drag is.** `a_drag_icon_is_drawn_at_the_pointer_and_follows_it`
//!    (`tests/client_dnd.rs`) reads it back from the output on both renderers.
//! 2. **The icon leaves a trail.** Its old rectangle is damaged when it moves and when the drag ends: the same test reads
//!    the old place back, and `a_drag_icon_damages_where_it_was_and_is_and_where_it_redraws` the damage.

use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{SurfaceAttributes, with_states};

use gnoblin_backend::render::compose::Content;
use gnoblin_render::Effects;
use gnoblin_render_frame::frame::{Layer, OutputFrame, Surface};
use gnoblin_types::{Color, OutputId, Rect};

use crate::State;
use crate::glue::ClientDrag;
use crate::state::committed_content;

/// The icon of the client drag under way.
#[derive(Debug)]
pub(crate) struct DragIcon {
    /// The client's icon surface.
    surface: WlSurface,
    /// Where the icon's surface starts from the drag point: the sum of the offsets of its commits.
    offset: Point<i32, Logical>,
    /// Set by a commit of the icon, so the next frame draws its new pixels where it stands.
    committed: bool,
}

impl DragIcon {
    /// The icon of a drag that starts now. A commit the client made before it started the drag has already set where
    /// the icon starts from the drag point.
    pub(crate) fn new(surface: WlSurface) -> Self {
        let offset = take_offset(&surface);
        Self {
            surface,
            offset,
            committed: true,
        }
    }
}

/// The offset the surface's last commit moved its content by, taken so that no later read adds it again.
fn take_offset(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceAttributes>()
            .current()
            .buffer_delta
            .take()
            .unwrap_or_default()
    })
}

impl State {
    /// Notes a commit of the drag icon's surface: its offset moves it, and its pixels are drawn again.
    pub(crate) fn drag_icon_committed(&mut self, surface: &WlSurface) {
        let Some(icon) = self.drag_icon.as_mut().filter(|icon| icon.surface == *surface) else {
            return;
        };
        icon.offset += take_offset(surface);
        icon.committed = true;
    }

    /// Where the drag is, in global layout coordinates: the pointer, or the touch point that drags.
    fn drag_point(&self) -> Option<Point<f64, Logical>> {
        match self.client_drag {
            ClientDrag::Idle => None,
            ClientDrag::Pointer => Some(self.pointer_position),
            ClientDrag::Touch { slot } => self.touch_location(slot),
        }
    }

    /// The drag icon's rectangle in global layout coordinates, with the buffer and crop it draws, while a drag with an
    /// icon that has a buffer is under way.
    fn drag_icon_drawn(&self) -> Option<(Rect, WlBuffer, Content)> {
        let icon = self.drag_icon.as_ref().filter(|icon| icon.surface.is_alive())?;
        let at = self.drag_point()?;
        let (buffer, content) = committed_content(&icon.surface)?;
        let rect = Rect::new(
            (at.x + f64::from(icon.offset.x)).round() as i32,
            (at.y + f64::from(icon.offset.y)).round() as i32,
            content.size.width,
            content.size.height,
        );
        Some((rect, buffer, content))
    }

    /// Tells the composer where the drag icon is drawn now, so its old and new places are damaged before the frame's
    /// damage is taken, and its place again when it committed new pixels.
    pub(crate) fn update_drag_icon(&mut self) {
        let redraw = self
            .drag_icon
            .as_mut()
            .is_some_and(|icon| std::mem::take(&mut icon.committed));
        let rect = self.drag_icon_drawn().map(|(rect, ..)| rect);
        self.composer.set_drag_icon(rect, redraw);
    }

    /// Composites the drag icon over `output`'s frame when it is on that output.
    pub(crate) fn push_drag_icon(&self, output: OutputId, frame: &mut OutputFrame) {
        let Some((rect, buffer, content)) = self.drag_icon_drawn() else {
            return;
        };
        let Some(origin) = self.output_rect(output) else {
            return;
        };
        let right = i64::from(rect.x) + i64::from(rect.width);
        let bottom = i64::from(rect.y) + i64::from(rect.height);
        let on_output = right > i64::from(origin.x)
            && bottom > i64::from(origin.y)
            && i64::from(rect.x) < i64::from(origin.x) + i64::from(origin.width)
            && i64::from(rect.y) < i64::from(origin.y) + i64::from(origin.height);
        if !on_output {
            return;
        }
        let Some(icon) = self.drag_icon.as_ref() else {
            return;
        };
        frame.push_layer(Layer::Surface(Surface {
            source: crate::glue::wp_color_representation_v1::source_of(&icon.surface, buffer),
            src: content.src,
            dst: Rect::new(rect.x - origin.x, rect.y - origin.y, rect.width, rect.height),
            transform: content.transform,
            opacity: 1.0,
            tint: Color::WHITE,
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::default(),
            model: None,
            secure: false,
            // The icon is untracked, so its layer has no key and is drawn whole.
            content: None,
        }));
    }

    /// Answers the drag icon's frame callbacks with the frame that shows it.
    pub(crate) fn answer_drag_icon_frame_callbacks(&self, time: u32) {
        if self.drag_icon_drawn().is_some()
            && let Some(icon) = &self.drag_icon
        {
            Self::done_frame_callbacks(&icon.surface, time);
        }
    }
}
