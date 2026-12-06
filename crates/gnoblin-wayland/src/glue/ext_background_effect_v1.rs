//! `gnoblin-wayland-ext-background-effect-v1`: the committed blur region of a window's surface.

use gnoblin_types::{Rect, WindowId};
use gnoblin_wayland_protocols::ext_background_effect_v1::{
    ExtBackgroundEffectV1ObservedBlurRect, disjoint, observed, with_blur_region,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::background_effect::ExtBackgroundEffectHandler;

use crate::State;
use crate::state::{committed_content, xdg_geometry};

impl ExtBackgroundEffectHandler for State {}

impl State {
    /// The committed blur region of a window's surface, as the control seam reads it.
    ///
    /// [`None`] means the window has no surface or its surface committed no region.
    pub(crate) fn window_blur_region(&self, window: WindowId) -> Option<Vec<ExtBackgroundEffectV1ObservedBlurRect>> {
        let surface = self.windows.get(&window)?.surface.wl_surface()?;
        with_blur_region(&surface, observed)
    }
}

/// The blur region `surface` committed, as the window node's `blur_region` holds it: `x`, `y`, `width`, `height` of each
/// rectangle, in logical pixels from the top-left of the window geometry. The rectangles do not overlap and are clipped to the
/// surface ([`disjoint`]). Empty while the surface asks for no blur or has no buffer.
pub(crate) fn published_blur_region(surface: &WlSurface) -> Vec<f64> {
    let Some(pieces) = with_blur_region(surface, observed) else {
        return Vec::new();
    };
    let Some((_, content)) = committed_content(surface) else {
        return Vec::new();
    };
    let bounds = Rect::new(0, 0, content.size.width, content.size.height);
    let (left, top) = xdg_geometry(surface).map_or((0, 0), |geometry| (geometry.loc.x, geometry.loc.y));
    disjoint(&pieces, bounds)
        .into_iter()
        .flat_map(|rect| {
            [
                f64::from(rect.x) - f64::from(left),
                f64::from(rect.y) - f64::from(top),
                f64::from(rect.width),
                f64::from(rect.height),
            ]
        })
        .collect()
}
