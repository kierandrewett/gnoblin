//! The pointer the session draws: the client's named shape or its own cursor surface, or the plugin's choice.
//!
//! `wp_cursor_shape_v1` and `wl_pointer.set_cursor` both end in [`SeatHandler::cursor_image`], so the
//! renderer has one value to read. The protocol is `gnoblin-wayland-wp-cursor-shape-v1`; what is here is
//! what the compositor does with the answer: it records it, builds the overlay that draws the theme's image,
//! or the client's surface (`cursor_surface.rs`), at the pointer, and tells the composer where the cursor
//! stands so its old and new places are damaged.

use crate::State;
use crate::plugin_cursor::CursorChoice;
use crate::server::CursorSettings;

use crate::log;

/// The cursor chain a session draws from: the theme, searched through the providers in order,
/// with a cache of the images read so far.
pub(crate) fn cursor_chain(cursor: &CursorSettings) -> gnoblin_cursor::CursorChain {
    gnoblin_cursor::CursorChain::new(
        std::sync::Arc::new(gnoblin_cursor::FsFiles::from_environment()),
        &cursor.theme,
        cursor
            .providers
            .iter()
            .copied()
            .map(gnoblin_cursor::ProviderKind::provider)
            .collect(),
        CURSOR_CACHE_BYTES,
    )
}

impl State {
    /// Records the cursor a client asked for, or the seat's arrow as a client loses the pointer. A drag a client asked
    /// for keeps its own shape until it ends (`request_drag.rs`): the seat still lets the client whose press started it
    /// set the cursor, and nothing it sets then is drawn.
    pub(crate) fn set_cursor_image(&mut self, image: smithay::input::pointer::CursorImageStatus) {
        if let Some(shape) = self.request_drag_cursor {
            log::debug!(area = "cursor", ?shape, "a drag a client asked for keeps its cursor");
            return;
        }
        self.show_cursor_image(image);
    }

    /// Draws `image` from the next frame.
    pub(crate) fn show_cursor_image(&mut self, image: smithay::input::pointer::CursorImageStatus) {
        log::debug!(area = "cursor", shape = ?match &image {
                smithay::input::pointer::CursorImageStatus::Named(icon) => Some(*icon),
                _ => None,
            },
            "the pointer image changed"
        );
        self.cursor_image = image;
        self.follow_cursor_surface();
        // Called from inside smithay's seat callback, where the pointer is locked, so the
        // composer is updated at the next frame instead.
        self.cursor_shape_changed = true;
    }

    /// Applies the cursor theme, size and providers a committed configuration names. The next
    /// frame draws the pointer from the new theme; the shape a client asked for is kept.
    pub(crate) fn apply_cursor_settings(&mut self, cursor: &CursorSettings) {
        log::debug!(area = "cursor", theme = %cursor.theme, size = cursor.size, "applied the committed cursor settings");
        self.cursor_chain = cursor_chain(cursor);
        self.cursor_size = cursor.size;
        self.cursor_shape_changed = true;
        self.refresh_x11_pointer();
    }

    /// Tells the composer where the cursor is drawn now, in global layout coordinates, so
    /// the places it was and is get damaged. `redraw` is set when the shape changed, so the
    /// cursor repaints where it stands.
    pub(crate) fn update_cursor(&mut self, redraw: bool) {
        let cursor = self.outputs.iter().find_map(|entry| {
            let overlay = self.pointer_cursor(entry.backend)?;
            let origin = self.output_rect(entry.backend)?;
            let dst = overlay.dst();
            Some(gnoblin_types::Rect {
                x: origin.x + dst.x,
                y: origin.y + dst.y,
                width: dst.width,
                height: dst.height,
            })
        });
        self.composer.set_cursor(cursor, redraw);
    }
}

/// The byte budget of the cursor chain's image cache.
pub(crate) const CURSOR_CACHE_BYTES: usize = 8 * 1024 * 1024;

impl State {
    /// The cursor to draw on `output` this frame: the plugin's choice while one stands (see `plugin_cursor`), else the
    /// client's: a named shape, or its own surface (`cursor_surface`). It is drawn when the pointer is on that output.
    pub(crate) fn pointer_cursor(
        &self,
        output: gnoblin_types::OutputId,
    ) -> Option<gnoblin_render_frame::frame::Overlay> {
        // A drag a client's request started shows its own shape for the whole drag, over a plugin's image or shape: the pointer
        // leaves the window as the window lags behind it, and a plugin node it crosses must not turn the resize arrow back into the
        // plain one (`request_drag.rs`). Only a plugin that hides the cursor outranks it.
        let choice = match (self.cursor_choice(), self.request_drag_cursor) {
            (CursorChoice::Hidden, _) => return None,
            (_, Some(shape)) => CursorChoice::Named(shape.name()),
            (CursorChoice::Client, None) => match &self.cursor_image {
                smithay::input::pointer::CursorImageStatus::Named(icon) => CursorChoice::Named(icon.name()),
                smithay::input::pointer::CursorImageStatus::Surface(_) => CursorChoice::Client,
                _ => return None,
            },
            (choice, None) => choice,
        };
        // The pointer's own place, not the seat's last delivered one: a pointer a plugin's grab or drag holds does not
        // move the seat's.
        let pointer = self.pointer_position;
        let rect = self.output_rect(output)?;
        let scale = self.output_scale(output)?;
        if !holds(rect, pointer) {
            return None;
        }
        let at = (pointer.x - f64::from(rect.x), pointer.y - f64::from(rect.y));
        match choice {
            CursorChoice::Image(images) => cursor_overlay(images, at, scale),
            CursorChoice::Named(name) => {
                let output_scale = gnoblin_types::Scale::new((scale * 1000.0).round() as u32, 1000);
                let images = self.cursor_chain.lookup(name, self.cursor_size, output_scale);
                cursor_overlay(&images, at, scale)
            }
            CursorChoice::Client => self.cursor_surface_overlay(at),
            CursorChoice::Hidden => None,
        }
    }

    /// Whether the client's own cursor surface is what the pointer shows: no plugin's choice stands over it and the
    /// pointer is on an output.
    pub(crate) fn client_cursor_on_screen(&self) -> bool {
        matches!(self.cursor_choice(), CursorChoice::Client)
            && matches!(
                self.cursor_image,
                smithay::input::pointer::CursorImageStatus::Surface(_)
            )
            && self
                .outputs
                .iter()
                .filter_map(|entry| self.output_rect(entry.backend))
                .any(|rect| holds(rect, self.pointer_position))
    }
}

/// Whether `point`, in global layout coordinates, is on the output at `rect`.
fn holds(rect: gnoblin_types::Rect, point: smithay::utils::Point<f64, smithay::utils::Logical>) -> bool {
    point.x >= f64::from(rect.x)
        && point.y >= f64::from(rect.y)
        && point.x < f64::from(rect.x) + f64::from(rect.width)
        && point.y < f64::from(rect.y) + f64::from(rect.height)
}

/// Builds the overlay that draws the first frame of `images` with its hotspot at `at`,
/// a point in the output's logical space. The frame is straight-alpha `0xAARRGGBB`, which
/// [`gnoblin_render_frame::image::Image`] takes as RGBA bytes; the overlay premultiplies it.
/// Animated cursors show their first frame only for now.
pub(crate) fn cursor_overlay(
    images: &gnoblin_cursor::CursorImages,
    at: (f64, f64),
    scale: f64,
) -> Option<gnoblin_render_frame::frame::Overlay> {
    let frame = images.frames().first()?;
    let (width, height) = (frame.width(), frame.height());
    let mut data = Vec::with_capacity(frame.pixels().len() * 4);
    for &pixel in frame.pixels() {
        data.extend_from_slice(&[
            (pixel >> 16) as u8,
            (pixel >> 8) as u8,
            pixel as u8,
            (pixel >> 24) as u8,
        ]);
    }
    let image =
        gnoblin_render_frame::image::Image::new(gnoblin_types::Size { width, height }, width as usize * 4, data)?;
    let (hotspot_x, hotspot_y) = images.hotspot();
    let dst = gnoblin_types::Rect {
        x: (at.0 - f64::from(hotspot_x) / scale).round() as i32,
        y: (at.1 - f64::from(hotspot_y) / scale).round() as i32,
        width: (f64::from(width) / scale).round() as u32,
        height: (f64::from(height) / scale).round() as u32,
    };
    gnoblin_render_frame::frame::Overlay::new(dst, &image)
}

#[cfg(test)]
mod tests {
    use super::cursor_overlay;
    use gnoblin_cursor::{CursorFrame, CursorImages};

    #[test]
    fn cursor_overlay_draws_the_first_frame_at_its_hotspot() {
        let frame = CursorFrame::new(2, 2, vec![0xff00_ff00; 4], 0).expect("frame");
        let images = CursorImages::new((1, 1), vec![frame]).expect("images");
        assert!(cursor_overlay(&images, (10.0, 10.0), 1.0).is_some());
        assert!(cursor_overlay(&images, (10.0, 10.0), 2.0).is_some());
    }
}
