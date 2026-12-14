//! A client's own cursor: the surface it gave `wl_pointer.set_cursor`, drawn at the pointer.
//!
//! A client that does not name a shape (`wp_cursor_shape_v1`) draws its cursor into a surface of the `cursor_image`
//! role. GTK 3, SDL, Xwayland and most games do. The session reads that surface's pixels once per commit into a
//! premultiplied picture and draws it as the frame's cursor, the same overlay a theme cursor is, so every renderer,
//! a capture with or without the cursor, the magnifier and a nested session's parent all show it as they show a theme
//! cursor.
//!
//! - **Where.** The hotspot is the `set_cursor` request's, in the surface's logical space, moved by every later commit
//!   of the surface that carries an offset (`wl_surface.offset`, or the `x`, `y` of an older client's `attach`):
//!   the protocol keeps the hotspot on the same pixel of the content, so an offset moves it the other way.
//! - **What.** The buffer's crop and scale come from the commit (`wp_viewport`, `wl_surface.set_buffer_scale`,
//!   `set_buffer_transform`), and the surface's subsurfaces are drawn over or under it as they are stacked. The picture
//!   keeps the finest pixel density of the surfaces it holds, so a buffer drawn at scale 2 stays sharp on an output of
//!   scale 2. A shared-memory buffer is read directly; a GPU buffer (`zwp_linux_dmabuf_v1`) is read back through the
//!   backend, the way a View reads one. A buffer the backend cannot read is not drawn.
//! - **When.** A commit makes the next frame read the picture again and repaint the cursor where it stands; a frame
//!   that shows it answers the surface's frame callbacks, so a client that animates its cursor goes on. `set_cursor`
//!   with no surface hides the pointer, and a plugin's cursor choice (`plugin_cursor.rs`) is drawn instead of it.
//!
//! # Failure modes
//!
//! The tests are in `tests/cursor_shape.rs`, each on the software, GLES and Vulkan renderers where it names one.
//!
//! 1. **The pointer disappears over a client that sets a surface.** The surface is drawn at the pointer minus its
//!    hotspot, and a capture without the cursor leaves it out:
//!    `a_cursor_surface_is_drawn_at_the_pointer_minus_its_hotspot_*`.
//! 2. **An animated cursor freezes or leaves a trail.** A commit redraws the cursor, damages where it was, and its
//!    frame callback is answered by the frame that shows it: the same test commits again with an offset and at
//!    scale 2.
//! 3. **A hidden cursor is drawn.** `set_cursor` with no surface draws nothing: the same test.
//! 4. **The client's cursor outlives the pointer leaving it, or wins over another's.** A shape named by another
//!    client is drawn when the pointer moves onto its window, and the surface again when its client sets it on
//!    entering: `a_named_shape_from_another_client_follows_a_cursor_surface_*`. A plugin's cursor is drawn over it
//!    while it stands: `a_plugins_cursor_shape_replaces_a_cursor_surface_until_the_plugin_clears_it`.
//! 5. **A huge cursor surface.** The picture is at most [`MAX_EDGE`] pixels on a side, made coarser when the surface
//!    is larger, so a client cannot make the compositor hold a large copy of its pixels.

use std::sync::{Arc, PoisonError};

use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Transform};
use smithay::wayland::compositor::{
    SubsurfaceCachedState, SurfaceAttributes, TraversalAction, get_parent, with_states, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::get_dmabuf;

use gnoblin_backend::render::compose::{Content, ReadDmabuf};
use gnoblin_render_frame::frame::Overlay;
use gnoblin_render_frame::geometry::TextureMap;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Rect, Size};

use crate::State;
use crate::log;
use crate::state::committed_content;

/// The largest edge of a cursor surface's picture, in pixels.
pub(crate) const MAX_EDGE: u32 = 512;

/// The client's cursor surface and its picture as of its last commit.
#[derive(Debug)]
pub(crate) struct SurfaceCursor {
    /// The surface of the `cursor_image` role.
    surface: WlSurface,
    /// The surface tree's pixels, premultiplied, rows packed; `None` while the surface has no buffer.
    picture: Option<Arc<Image>>,
    /// Where the picture lands from the pointer, in logical pixels: its top-left corner from the hotspot, and its size.
    place: Rect,
    /// Set by a commit or a new hotspot, so the next frame reads the picture again.
    stale: bool,
}

impl SurfaceCursor {
    fn new(surface: WlSurface) -> Self {
        Self {
            surface,
            picture: None,
            place: Rect::EMPTY,
            stale: true,
        }
    }
}

impl State {
    /// Follows a cursor a client set: a surface is read at the next frame, and anything else forgets the last one.
    pub(crate) fn follow_cursor_surface(&mut self) {
        match &self.cursor_image {
            CursorImageStatus::Surface(surface) => match &mut self.surface_cursor {
                // The same surface with a new hotspot.
                Some(cursor) if cursor.surface == *surface => cursor.stale = true,
                _ => self.surface_cursor = Some(SurfaceCursor::new(surface.clone())),
            },
            _ => self.surface_cursor = None,
        }
    }

    /// Notes a commit of a surface in the cursor surface's tree: an offset on the cursor surface itself moves the
    /// hotspot, and the next frame reads the picture again and repaints the cursor where it stands.
    pub(crate) fn cursor_surface_committed(&mut self, surface: &WlSurface) {
        let Some(cursor) = self.surface_cursor.as_mut() else {
            return;
        };
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if root != cursor.surface {
            return;
        }
        if *surface == cursor.surface {
            with_states(surface, |states| {
                let delta = states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer_delta
                    .take();
                if let (Some(delta), Some(attributes)) = (delta, states.data_map.get::<CursorImageSurfaceData>()) {
                    attributes.lock().unwrap_or_else(PoisonError::into_inner).hotspot -= delta;
                }
            });
        }
        cursor.stale = true;
        self.cursor_shape_changed = true;
    }

    /// Reads the cursor surface's picture again when it changed since the last frame. `reader` reads a GPU buffer back.
    pub(crate) fn refresh_cursor_surface(&mut self, reader: &mut ReadDmabuf<'_>) {
        let Some(cursor) = self.surface_cursor.as_mut().filter(|cursor| cursor.stale) else {
            return;
        };
        cursor.stale = false;
        let hotspot = with_states(&cursor.surface, |states| {
            states
                .data_map
                .get::<CursorImageSurfaceData>()
                .map(|attributes| attributes.lock().unwrap_or_else(PoisonError::into_inner).hotspot)
        })
        .unwrap_or_default();
        match picture(&cursor.surface, reader) {
            Some((image, bounds)) => {
                cursor.picture = Some(Arc::new(image));
                cursor.place = Rect::new(bounds.x - hotspot.x, bounds.y - hotspot.y, bounds.width, bounds.height);
            }
            None => cursor.picture = None,
        }
    }

    /// The cursor surface's overlay with the pointer at `at`, a point of the output's logical space.
    pub(crate) fn cursor_surface_overlay(&self, at: (f64, f64)) -> Option<Overlay> {
        let cursor = self
            .surface_cursor
            .as_ref()
            .filter(|cursor| cursor.surface.is_alive())?;
        let picture = cursor.picture.as_ref()?;
        let dst = Rect::new(
            at.0.round() as i32 + cursor.place.x,
            at.1.round() as i32 + cursor.place.y,
            cursor.place.width,
            cursor.place.height,
        );
        Overlay::premultiplied(dst, Arc::clone(picture))
    }

    /// Answers the cursor surface's frame callbacks when the frame shows it.
    pub(crate) fn answer_cursor_surface_frame_callbacks(&self, time: u32) {
        if let Some(cursor) = &self.surface_cursor
            && cursor.picture.is_some()
            && cursor.surface.is_alive()
            && self.client_cursor_on_screen()
        {
            Self::done_frame_callbacks(&cursor.surface, time);
        }
    }
}

/// One surface of the cursor's tree that is drawn: its pixels, how they are cropped and turned, and where its top-left
/// corner is from the cursor surface's, in logical pixels.
struct Part {
    pixels: Image,
    content: Content,
    at: Point<i32, Logical>,
}

/// The pixels of a client's buffer: a shared-memory buffer read directly, a GPU buffer through `reader`.
fn pixels(buffer: &WlBuffer, reader: &mut ReadDmabuf<'_>) -> Option<Image> {
    match get_dmabuf(buffer) {
        Ok(dmabuf) => reader(dmabuf),
        Err(_) => gnoblin_render_frame::shm::readback(buffer)
            .map_err(|error| log::debug!(area = "cursor", %error, "a cursor surface's buffer was not read"))
            .ok(),
    }
}

/// The surfaces of `root`'s tree that are drawn, bottom first. A surface with no buffer is not drawn, and neither is
/// anything that hangs from it.
fn parts(root: &WlSurface, reader: &mut ReadDmabuf<'_>) -> Vec<Part> {
    // Smithay keeps a surface's children bottom first with the surface itself among them, and a traversal visits them
    // in that order. The location is read here, while the traversal holds the surface's data; the buffers are read
    // after.
    let mut painted: Vec<(WlSurface, Option<WlSurface>, Point<i32, Logical>)> = Vec::new();
    with_surface_tree_upward(
        root,
        None::<WlSurface>,
        |surface, _, _| TraversalAction::DoChildren(Some(surface.clone())),
        |surface, states, parent| {
            let location = states.cached_state.get::<SubsurfaceCachedState>().current().location;
            painted.push((surface.clone(), parent.clone(), location));
        },
        |_, _, _| true,
    );
    let contents: Vec<Option<(WlBuffer, Content)>> =
        painted.iter().map(|(surface, ..)| committed_content(surface)).collect();
    let mut parts = Vec::new();
    for (index, (_, parent, location)) in painted.iter().enumerate() {
        let Some((buffer, content)) = &contents[index] else {
            continue;
        };
        // Where it is from the root, if every surface it hangs from is drawn.
        let mut at = Point::<i32, Logical>::from((0, 0));
        let mut hangs_from = parent.as_ref().map(|parent| (parent, *location));
        let mut drawn = true;
        while let Some((parent, location)) = hangs_from {
            at += location;
            let Some(above) = painted.iter().position(|(surface, ..)| surface == parent) else {
                drawn = false;
                break;
            };
            if contents[above].is_none() {
                drawn = false;
                break;
            }
            hangs_from = painted[above].1.as_ref().map(|grand| (grand, painted[above].2));
        }
        if !drawn || content.size.width == 0 || content.size.height == 0 {
            continue;
        }
        if let Some(pixels) = pixels(buffer, reader) {
            parts.push(Part {
                pixels,
                content: *content,
                at,
            });
        }
    }
    parts
}

/// Whether a buffer transform exchanges the axes.
fn quarter_turn(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

/// The picture of `root`'s surface tree, premultiplied with the rows packed, and its rectangle in logical pixels from
/// `root`'s top-left corner. `None` when nothing of the tree is drawn.
fn picture(root: &WlSurface, reader: &mut ReadDmabuf<'_>) -> Option<(Image, Rect)> {
    let parts = parts(root, reader);
    let bounds = parts
        .iter()
        .map(|part| Rect::new(part.at.x, part.at.y, part.content.size.width, part.content.size.height))
        .reduce(Rect::union)
        .filter(|bounds| !bounds.is_empty())?;
    // Pixels per logical pixel: the finest of the parts, so none is drawn coarser than its buffer.
    let density = parts
        .iter()
        .map(|part| {
            let (across, down) = if quarter_turn(part.content.transform) {
                (part.content.src.height, part.content.src.width)
            } else {
                (part.content.src.width, part.content.src.height)
            };
            (across / f64::from(part.content.size.width)).max(down / f64::from(part.content.size.height))
        })
        .fold(0.0_f64, f64::max)
        .min(f64::from(MAX_EDGE) / f64::from(bounds.width.max(bounds.height)));
    if density.is_nan() || density <= 0.0 {
        return None;
    }
    let size = Size::new(
        ((f64::from(bounds.width) * density).ceil() as u32).clamp(1, MAX_EDGE),
        ((f64::from(bounds.height) * density).ceil() as u32).clamp(1, MAX_EDGE),
    );
    let stride = size.width as usize * 4;
    let mut data = vec![0_u8; stride * size.height as usize];
    for part in &parts {
        draw(&mut data, size, bounds, density, part);
    }
    Some((Image::new(size, stride, data)?, bounds))
}

/// Draws `part` over the picture `data` of `size` pixels, which covers `bounds` at `density` pixels per logical
/// pixel. Each pixel samples the nearest pixel of the part's buffer through the crop and turn the renderers sample it
/// with ([`TextureMap::oriented`]), and is blended over what is below it, premultiplied.
fn draw(data: &mut [u8], size: Size, bounds: Rect, density: f64, part: &Part) {
    let source = part.pixels.size();
    let (source_width, source_height) = (f64::from(source.width), f64::from(source.height));
    if source.width == 0 || source.height == 0 {
        return;
    }
    let src = part.content.src;
    let map = TextureMap::oriented(
        [
            (src.x / source_width) as f32,
            (src.y / source_height) as f32,
            (src.width / source_width) as f32,
            (src.height / source_height) as f32,
        ],
        part.content.transform,
    );
    let left = f64::from(part.at.x - bounds.x);
    let top = f64::from(part.at.y - bounds.y);
    let (width, height) = (f64::from(part.content.size.width), f64::from(part.content.size.height));
    let first_x = (left * density).round().max(0.0) as u32;
    let first_y = (top * density).round().max(0.0) as u32;
    let end_x = (((left + width) * density).round() as u32).min(size.width);
    let end_y = (((top + height) * density).round() as u32).min(size.height);
    let stride = size.width as usize * 4;
    let pixels = part.pixels.data();
    for y in first_y..end_y {
        let local_y = ((f64::from(y) + 0.5) / density - top) / height;
        for x in first_x..end_x {
            let local_x = ((f64::from(x) + 0.5) / density - left) / width;
            let [u, v] = map.sample([local_x as f32, local_y as f32]);
            let column = ((f64::from(u) * source_width).floor().max(0.0) as u32).min(source.width - 1);
            let row = ((f64::from(v) * source_height).floor().max(0.0) as u32).min(source.height - 1);
            let from = row as usize * part.pixels.stride() + column as usize * 4;
            let Some(&[red, green, blue, alpha]) = pixels.get(from..from + 4) else {
                continue;
            };
            let to = y as usize * stride + x as usize * 4;
            let below = &mut data[to..to + 4];
            let keep = 255 - u32::from(alpha);
            for (channel, over) in below.iter_mut().zip([red, green, blue, alpha]) {
                *channel = (u32::from(over) + (u32::from(*channel) * keep + 127) / 255).min(255) as u8;
            }
        }
    }
}
