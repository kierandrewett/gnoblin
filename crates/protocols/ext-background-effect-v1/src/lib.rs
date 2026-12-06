//! XML protocol `ext_background_effect_v1` (`<protocol name="ext_background_effect_v1">`); interfaces served: `ext_background_effect_manager_v1`, `ext_background_effect_surface_v1`.
//!
//! `ext_background_effect_manager_v1` (staging): a blur behind a client's own surface.
//!
//! Smithay implements the requests. A bind of the manager reports the capability, and
//! `get_background_effect` attaches an effect object per surface. `set_blur_region` and
//! `unset_blur_region` are staged in the surface's cached state by Smithay and take
//! effect on the surface's next commit. This module gates the bind through the access
//! roster and cuts the committed region into rectangles that do not overlap ([`disjoint`]),
//! which the window's node publishes as `blur_region` for a plugin to draw.
//!
//! ## Failure modes first
//!
//! 1. **A client blurs outside its own surface.** The region is per surface and is only
//!    read for that surface, so no client reads another client's pixels through this
//!    protocol. Covered by `tests/background_effect.rs`.
//! 2. **A staged region applies before commit.** Smithay keeps it pending until commit.
//! 3. **The global is advertised when the roster refuses it.** The bind is refused by
//!    `can_view`, so the client never sees the global.
//! 4. **An unset region still reads back as set.** Unsetting clears the committed region.

use std::sync::Arc;

use gnoblin_types::Rect;
use gnoblin_wayland_api::access::{Access, AccessPolicy, Global};
use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};
use smithay::reexports::wayland_protocols::ext::background_effect::v1::server::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1;
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New};
use smithay::wayland::background_effect::{BackgroundEffectSurfaceCachedState, ExtBackgroundEffectHandler};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes, with_states};
use smithay::wayland::{GlobalData, GlobalDispatch2};

/// The version this session serves: the staging protocol's first version.
const MANAGER_VERSION: u32 = 1;

/// One piece of a committed blur region.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtBackgroundEffectV1ObservedBlurRect {
    /// A rectangle the region covers.
    Add(Rect),
    /// A rectangle the region removes from what it covers so far.
    Subtract(Rect),
}

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "ext-background-effect-v1",
    interfaces: &[ServedInterface::new(
        "ext_background_effect_manager_v1",
        MANAGER_VERSION,
    )],
    privilege: Privilege::Roster(Global::BackgroundEffect),
};

/// Creates the `ext_background_effect_manager_v1` global gated by the access roster.
pub fn register<D>(registrar: &Registrar<'_>) -> GlobalId
where
    D: GlobalDispatch<ExtBackgroundEffectManagerV1, ExtBackgroundEffectV1ManagerGlobalData> + 'static,
{
    registrar.display().create_global::<D, ExtBackgroundEffectManagerV1, _>(
        MANAGER_VERSION,
        ExtBackgroundEffectV1ManagerGlobalData {
            access: Arc::clone(registrar.access()),
        },
    )
}

/// The global's data: the roster, consulted at every bind.
pub struct ExtBackgroundEffectV1ManagerGlobalData {
    access: Arc<Access>,
}

impl<D> GlobalDispatch2<ExtBackgroundEffectManagerV1, D> for ExtBackgroundEffectV1ManagerGlobalData
where
    D: ExtBackgroundEffectHandler + Dispatch<ExtBackgroundEffectManagerV1, GlobalData> + 'static,
{
    fn bind(
        &self,
        state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        // Smithay's own request handling takes the manager object from here, and the
        // manager announces the capability it serves, as Smithay's own bind does.
        let manager = data_init.init(resource, GlobalData);
        manager.capabilities(state.capabilities());
    }

    fn can_view(&self, client: &Client) -> bool {
        AccessPolicy::allows(&*self.access, &client.id(), Global::BackgroundEffect)
    }
}

/// The committed blur region of a surface, or [`None`] when it has none.
///
/// Read at every commit of a window's surface; the region is read under the surface's
/// state lock and nothing is copied.
pub fn with_blur_region<T>(surface: &WlSurface, f: impl FnOnce(&RegionAttributes) -> T) -> Option<T> {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<BackgroundEffectSurfaceCachedState>();
        cached.current().blur_region.as_ref().map(f)
    })
}

/// The pieces of a committed region, in the order the client sent them.
pub fn observed(region: &RegionAttributes) -> Vec<ExtBackgroundEffectV1ObservedBlurRect> {
    region
        .rects
        .iter()
        .map(|(kind, rect)| {
            let rect = Rect {
                x: rect.loc.x,
                y: rect.loc.y,
                width: u32::try_from(rect.size.w).unwrap_or(0),
                height: u32::try_from(rect.size.h).unwrap_or(0),
            };
            match kind {
                RectangleKind::Add => ExtBackgroundEffectV1ObservedBlurRect::Add(rect),
                RectangleKind::Subtract => ExtBackgroundEffectV1ObservedBlurRect::Subtract(rect),
            }
        })
        .collect()
}

/// The most rectangles [`disjoint`] gives: a region cut into more is given as the one rectangle that holds them all.
pub const MAX_RECTS: usize = 64;

/// The area the pieces of a region cover, clipped to `bounds`, as rectangles that do not overlap: each added rectangle less
/// what is held already, and each subtracted one taken out of what is held, in the client's order. A region cut into more than
/// [`MAX_RECTS`] rectangles is the one rectangle that holds them all. Empty when the region covers nothing inside `bounds`.
#[must_use]
pub fn disjoint(pieces: &[ExtBackgroundEffectV1ObservedBlurRect], bounds: Rect) -> Vec<Rect> {
    let mut held: Vec<Rect> = Vec::new();
    for piece in pieces {
        match *piece {
            ExtBackgroundEffectV1ObservedBlurRect::Add(rect) => {
                let Some(rect) = rect.intersection(bounds) else {
                    continue;
                };
                let mut new = vec![rect];
                for old in &held {
                    new = new.into_iter().flat_map(|piece| minus(piece, *old)).collect();
                }
                held.extend(new);
            }
            ExtBackgroundEffectV1ObservedBlurRect::Subtract(rect) => {
                held = held.into_iter().flat_map(|piece| minus(piece, rect)).collect();
            }
        }
    }
    if held.len() > MAX_RECTS {
        return vec![bounding(&held)];
    }
    held
}

/// What is left of `from` once `cut` is taken out: up to four rectangles, the band above the cut, the band below it, and the
/// pieces left and right of it between the two.
fn minus(from: Rect, cut: Rect) -> Vec<Rect> {
    let Some(inner) = from.intersection(cut) else {
        return vec![from];
    };
    let (top, bottom) = (i64::from(from.y), from.bottom());
    let (inner_top, inner_bottom) = (i64::from(inner.y), inner.bottom());
    let band = |x: i64, y: i64, right: i64, bottom: i64| -> Option<Rect> {
        let width = u32::try_from(right - x).ok().filter(|width| *width > 0)?;
        let height = u32::try_from(bottom - y).ok().filter(|height| *height > 0)?;
        Some(Rect::new(i32::try_from(x).ok()?, i32::try_from(y).ok()?, width, height))
    };
    let (left, right) = (i64::from(from.x), from.right());
    [
        band(left, top, right, inner_top),
        band(left, inner_bottom, right, bottom),
        band(left, inner_top, i64::from(inner.x), inner_bottom),
        band(inner.right(), inner_top, right, inner_bottom),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The one rectangle that holds every rectangle of `rects` (which is not empty).
fn bounding(rects: &[Rect]) -> Rect {
    let left = rects.iter().map(|rect| i64::from(rect.x)).min().unwrap_or(0);
    let top = rects.iter().map(|rect| i64::from(rect.y)).min().unwrap_or(0);
    let right = rects.iter().map(|rect| rect.right()).max().unwrap_or(left);
    let bottom = rects.iter().map(|rect| rect.bottom()).max().unwrap_or(top);
    Rect::new(
        i32::try_from(left).unwrap_or(i32::MIN),
        i32::try_from(top).unwrap_or(i32::MIN),
        u32::try_from(right - left).unwrap_or(u32::MAX),
        u32::try_from(bottom - top).unwrap_or(u32::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExtBackgroundEffectV1ObservedBlurRect::{Add, Subtract};

    const SURFACE: Rect = Rect::new(0, 0, 200, 150);

    fn area(rects: &[Rect]) -> u64 {
        rects.iter().map(|rect| rect.area()).sum()
    }

    fn overlaps(rects: &[Rect]) -> bool {
        rects
            .iter()
            .enumerate()
            .any(|(at, rect)| rects[at + 1..].iter().any(|other| rect.intersects(*other)))
    }

    #[test]
    fn one_rectangle_is_itself_and_one_outside_the_surface_is_nothing() {
        assert_eq!(
            disjoint(&[Add(Rect::new(10, 10, 50, 40))], SURFACE),
            [Rect::new(10, 10, 50, 40)]
        );
        assert!(disjoint(&[Add(Rect::new(300, 0, 50, 50))], SURFACE).is_empty());
        assert!(disjoint(&[], SURFACE).is_empty());
    }

    #[test]
    fn a_rectangle_past_the_surface_is_clipped_to_it() {
        assert_eq!(
            disjoint(&[Add(Rect::new(150, 100, 100, 100))], SURFACE),
            [Rect::new(150, 100, 50, 50)]
        );
        assert_eq!(
            disjoint(&[Add(Rect::new(-20, -20, 40, 40))], SURFACE),
            [Rect::new(0, 0, 20, 20)]
        );
    }

    #[test]
    fn overlapping_rectangles_cover_their_union_once() {
        let rects = disjoint(
            &[Add(Rect::new(0, 0, 100, 100)), Add(Rect::new(50, 50, 100, 100))],
            SURFACE,
        );
        assert!(!overlaps(&rects), "{rects:?}");
        assert_eq!(area(&rects), 100 * 100 + 100 * 100 - 50 * 50);
    }

    #[test]
    fn a_subtracted_rectangle_leaves_a_hole_and_a_later_add_fills_it() {
        let holed = disjoint(
            &[Add(Rect::new(0, 0, 100, 100)), Subtract(Rect::new(20, 20, 60, 60))],
            SURFACE,
        );
        assert_eq!(
            holed,
            [
                Rect::new(0, 0, 100, 20),
                Rect::new(0, 80, 100, 20),
                Rect::new(0, 20, 20, 60),
                Rect::new(80, 20, 20, 60),
            ]
        );
        let filled = disjoint(
            &[
                Add(Rect::new(0, 0, 100, 100)),
                Subtract(Rect::new(20, 20, 60, 60)),
                Add(Rect::new(40, 40, 10, 10)),
            ],
            SURFACE,
        );
        assert!(!overlaps(&filled), "{filled:?}");
        assert_eq!(area(&filled), 100 * 100 - 60 * 60 + 10 * 10);
        assert_eq!(
            disjoint(
                &[Subtract(Rect::new(0, 0, 10, 10)), Add(Rect::new(0, 0, 10, 10))],
                SURFACE
            ),
            [Rect::new(0, 0, 10, 10)],
            "a subtract takes out only what is held before it"
        );
    }

    #[test]
    fn more_than_the_most_rectangles_is_the_one_that_holds_them() {
        // A comb of 65 one-pixel teeth.
        let teeth: Vec<_> = (0..65).map(|tooth| Add(Rect::new(tooth * 2, 10, 1, 5))).collect();
        assert_eq!(disjoint(&teeth[..64], SURFACE).len(), 64);
        assert_eq!(disjoint(&teeth, SURFACE), [Rect::new(0, 10, 129, 5)]);
    }
}
