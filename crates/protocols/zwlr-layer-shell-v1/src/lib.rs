//! XML protocol `wlr_layer_shell_unstable_v1` (`<protocol name="wlr_layer_shell_unstable_v1">`); interfaces served: `zwlr_layer_shell_v1`.
//!
//! `zwlr_layer_shell_v1`: bars, docks, overlays and what they reserve.
//!
//! A layer surface is placed against an output's edges rather than by the window
//! policy: the client names its layer, its anchors, its margins and its exclusive
//! zone, and the compositor answers with a configure size. This module is the whole
//! of that: it computes the rectangle, sends the configure, and turns the exclusive
//! zones into the output's reserved insets, so the work area a maximised window
//! gets is the space the bars left over.
//!
//! ## What a layer surface is not
//!
//! A layer surface is not a window. The window record places, stacks and focuses
//! windows; a bar is placed by its anchors and focused by its keyboard
//! interactivity, so routing it through the record would invent a window with a
//! work-area constraint of its own. The two meet at exactly one point, the reserved
//! insets, which is the same seam a configuration's monitor insets would use.
//!
//! Nor is it a record in a registry. A layer registry once named every surface and nothing read the names back:
//! stacking, hit testing, zones and keyboard never consulted it, so it was deleted. What the session knows of a layer surface is
//! `SessionSnapshot::layers`: its namespace, layer, rectangle, zone and whether it is mapped. The protocol owns
//! the rest.
//!
//! ## Drawing
//!
//! The composer draws a layer surface's buffer (`gnoblin-backend`, `render/compose/layers.rs`) at the rectangle this module
//! computes, or the plugin's, and `layer_draw.rs` is what the pointer, the keyboard and the frame callbacks do with it. A commit
//! hands the composer the buffer and places every surface of the output again, because a bar's strip moves the surfaces that
//! come after it (`State::layer_arrange`). The tests that read pixels, the pointer and the callbacks are in
//! `tests/layer_draw.rs`; the ones above assert on the configure, the published rectangle and the work area.
//!
//! ## The plugin's say
//!
//! Each layer surface has a `surface` node in the tree, made when the client creates it and removed with it. A plugin that
//! holds the tree reads what the client asked for there (`namespace`, `layer`, `anchor`, `margin`, `requested_size`,
//! `exclusive_zone`) and may take the placement over with `placement_override`.
//! The protocol's arithmetic (`place`) still runs and stays what the node shows while the plugin does not place the
//! surface. When it does, the plugin's rectangle stands, the surface is configured at that size and the surface's popups
//! and the published rectangle follow it, and the plugin's `reserve` replaces the strip the exclusive zone takes out of
//! the work area. A locked session, a plugin that stops placing the surface and a plugin that detaches all hand the surface
//! back to the protocol at the next frame (`State::follow_layer_overrides`).
//!
//! A plugin's own nodes are drawn with the windows, between the `bottom` and `top` layers, unless the plugin names another
//! `band` for a node: the node is then drawn, and found by the pointer, just above the surfaces of that layer, so a node at
//! `overlay` covers every bar and only the popups of layer surfaces are over it (`tests/layer_draw.rs`).
//!
//! ## Failure modes first
//!
//! Each is a test in `tests/layer_shell.rs` unless it says otherwise.
//!
//! 1. **A layer surface with no anchors and no size covers the output.** The
//!    protocol has no answer for "fill the screen" without anchors, and a surface
//!    that asked for zero in one axis without anchoring both edges is a
//!    client error: Smithay refuses the commit, the client is disconnected and the
//!    session, the work area and every other client are untouched —
//!    `a_zero_size_surface_with_no_anchors_is_a_client_error` (and the pure
//!    `place` unit tests below for the arithmetic).
//! 2. **An exclusive zone survives the surface it belongs to.** The reserved insets
//!    are recomputed from the surfaces that are alive on every change and every
//!    destruction, so a bar that exits gives its strip back —
//!    `a_bar_that_disappears_gives_its_strip_back`.
//! 3. **An exclusive zone is honoured for a surface that may not reserve anything.**
//!    Only a surface against one edge reserves: one anchor, or an edge and both edges beside it (a top bar, a full-height
//!    side dock). A corner reserves only along the edge `set_exclusive_edge` names, and two opposite edges, all four or none
//!    reserve nothing (`reservation_edge`): `an_exclusive_zone_needs_one_anchored_edge`,
//!    `a_side_dock_reserves_its_side_and_a_corner_only_the_edge_it_names`.
//! 4. **A bar's strip is taken out of the screen instead of the work area.** The
//!    reserved insets go to the window manager, which recomputes the work area, so a
//!    maximised window shrinks and an unmapped output keeps its full rectangle —
//!    `a_bar_shrinks_the_work_area_a_maximised_window_gets`.
//! 5. **A keyboard-exclusive surface loses focus to the next window that maps.** The
//!    grab is recomputed after every change and the window manager's focus effects
//!    respect it, so an exclusive top-layer surface keeps the keyboard —
//!    `an_exclusive_surface_keeps_the_keyboard`.
//! 6. **A layer surface reserves against an output that is gone.** A disconnected
//!    output drops its reservation and its surfaces' rectangles instead of leaving a
//!    strip reserved for ever: `a_disconnected_output_reserves_nothing`.
//! 7. **A surface that moves to another layer is still published in the old one.** The next commit carries the
//!    layer, and the published entry follows it without a second entry or a moved strip —
//!    `a_surface_that_changes_layer_is_published_in_the_one_it_moved_to`.
//! 8. **A bar's margin is left out of its strip.** A bar drawn a margin away from its edge reserves its zone and that
//!    margin (`zone_strip`), so a maximised window starts below the bar and not under it. Clients state the zone from
//!    their own edge and leave the margin to the compositor: `a_bar_with_a_margin_reserves_its_zone_and_the_margin_on_its_edge`.
//! 8. **Two surfaces in one namespace collide.** A namespace is the client's name for its surface, not a key, so
//!    two surfaces may share it: both are kept, each reserves its own strip, and the first to exit gives back
//!    only its own — `two_bars_in_one_namespace_each_keep_their_own_strip`.
//! 9. **A surface below the plugin layer holds the keyboard.** Only top and overlay surfaces are granted
//!    exclusive focus, and a window that may take focus gets the keyboard from a bottom one —
//!    `a_top_layer_surface_holds_the_keyboard_from_a_window_that_may_take_focus` and
//!    `a_bottom_layer_surface_does_not_hold_the_keyboard_from_a_window`.
//! 10. **A bar's menu is placed against the monitor instead of the bar.** The popup is configured where its
//!     positioner put it, measured from the bar, and a reposition keeps it inside the bar's rectangle —
//!     `a_popup_of_a_bar_is_placed_against_the_bar` and
//!     `a_popup_of_a_bar_that_is_repositioned_stays_inside_the_bar`.
//! 11. **A plugin's placement outlives its permission.** A surface the plugin stopped placing, the session's lock and the
//!     plugin's detach put the protocol's rectangle, configure and strip back, and a write to the node's rectangle that is
//!     not honoured is written back —
//!     `a_layer_surface_goes_back_to_the_protocol_when_the_plugin_lets_go_or_stops_placing_it` and
//!     `a_write_to_a_layer_surfaces_rectangle_without_the_override_is_not_honoured_and_is_written_back`.
//! 12. **The plugin's rectangle is not what the client is told.** The client is configured at the size the plugin chose, an
//!     axis the plugin left at 0 keeps the protocol's —
//!     `a_plugin_that_places_a_layer_surface_sets_its_rectangle_its_configure_and_its_strip`.

use smithay::reexports::wayland_server::GlobalDispatch;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Size};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceCachedState, Margins,
    WlrLayerShellState,
};

use gnoblin_types::{Edge, Insets, NodeId, OutputId, Rect};
use gnoblin_wayland_api::access::Global;
use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};
use gnoblin_wayland_types::layer::{LayerBand, LayerNodeInfo, LayerOverride};

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "zwlr-layer-shell-v1",
    interfaces: &[ServedInterface::new("zwlr_layer_shell_v1", 5)],
    privilege: Privilege::Roster(Global::LayerShell),
};

/// Creates the `zwlr_layer_shell_v1` global.
pub fn register<D>(registrar: &Registrar<'_>) -> WlrLayerShellState
where
    D: GlobalDispatch<
            smithay::reexports::wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_shell_v1::ZwlrLayerShellV1,
            smithay::wayland::shell::wlr_layer::WlrLayerShellGlobalData,
        > + 'static,
{
    WlrLayerShellState::new_with_filter::<D, _>(registrar.display(), registrar.filter(Global::LayerShell))
}

/// One layer surface the session is showing.
pub struct ZwlrLayerShellV1LayerEntry {
    /// The protocol object, which is also what a configure is sent through.
    pub surface: LayerSurface,
    /// The namespace the client named, which is how a plugin recognises its own bars.
    pub namespace: String,
    /// The layer it asked to be drawn in.
    pub layer: Layer,
    /// The output it is on, resolved from the client's hint or the first output.
    pub output: Option<OutputId>,
    /// The rectangle it occupies in global logical coordinates.
    pub rect: Rect,
    /// The exclusive zone it asked for, as the protocol states it.
    pub exclusive: ExclusiveZone,
    /// The edge that zone lies along, when the anchors make it meaningful.
    pub edge: Option<Edge>,
    /// The margins it asked for. The one on `edge` is part of its strip ([`zone_strip`]).
    pub margin: Margins,
    /// How much keyboard it wants.
    pub keyboard: KeyboardInteractivity,
    /// Whether it has committed a buffer, which is what "shown" means here.
    pub mapped: bool,
    /// Whether its output has been told the surface is on it (`wl_surface.enter`), which it is from the surface's first
    /// buffer.
    pub entered: bool,
    /// Whether the client has committed since it made the surface. Until it has it is not placed and not told anything: the
    /// protocol answers the first commit with the first configure.
    pub committed: bool,
    /// What the plugin sees of it: the node the tree names it by, made when the client created the surface.
    pub node: Option<NodeId>,
    /// What the client asked for and where it is, as the node publishes it.
    pub info: LayerNodeInfo,
    /// What the plugin wrote on the node and the compositor acted on at the last placement, when the plugin placed the
    /// surface (`placement_override`) and the session was unlocked. Compared with what the node says now, so a change is
    /// noticed without a commit from the client.
    pub placed: Option<LayerOverride>,
    /// The strip the plugin chose for the surface to reserve instead of its own exclusive zone's.
    pub reserve_override: Option<Insets>,
}

impl ZwlrLayerShellV1LayerEntry {
    /// The reserved insets this surface contributes to its output.
    ///
    /// Only a strip along one edge reserves anything ([`reservation_edge`]): the zone and the margin on that edge
    /// ([`zone_strip`]).
    pub fn reserve(&self) -> Insets {
        if let Some(insets) = self.reserve_override {
            return insets;
        }
        let ExclusiveZone::Exclusive(amount) = self.exclusive else {
            return Insets::ZERO;
        };
        zone_strip(amount, self.edge, self.margin)
    }

    /// Whether the surface takes a strip out of its output: it asked for an exclusive zone, or the plugin gave it a strip.
    pub fn reserves(&self) -> bool {
        matches!(self.exclusive, ExclusiveZone::Exclusive(_)) || !self.reserve().is_zero()
    }

    /// Whether the surface may be given the keyboard when the user clicks it: it asked for focus on demand, or it asked for
    /// exclusive focus on a layer the protocol grants none on (`background` and `bottom` use normal focus semantics).
    pub fn takes_focus_on_click(&self) -> bool {
        match self.keyboard {
            KeyboardInteractivity::OnDemand => true,
            KeyboardInteractivity::Exclusive => matches!(self.layer, Layer::Background | Layer::Bottom),
            KeyboardInteractivity::None => false,
        }
    }
}

/// The layer surfaces, in creation order, and what they have reserved.
#[derive(Default)]
pub struct ZwlrLayerShellV1Layers {
    pub entries: Vec<ZwlrLayerShellV1LayerEntry>,
    /// The insets each output last reported to the window manager.
    pub reserved: std::collections::BTreeMap<OutputId, Insets>,
    /// The surface that has the keyboard because the user clicked it and it asked for focus on demand. It keeps the
    /// keyboard until the user clicks something else, a window takes the focus, or the surface goes.
    pub on_demand: Option<WlSurface>,
    /// The surface the keyboard was last given to because of the layer rules (an exclusive surface, or one the user focused
    /// on demand). The keyboard is moved when what the rules want changes and not otherwise, so a bar that redraws does not
    /// take the keyboard back from the popup grab of its own menu.
    pub keyboard_holder: Option<WlSurface>,
}

impl ZwlrLayerShellV1Layers {
    /// The surface that holds the keyboard, if any.
    ///
    /// Only the top and overlay layers take exclusive focus: a background or bottom
    /// surface asking for it may still be focused by the user, which is the
    /// protocol's own distinction between the two. The seat gives it to the topmost layer that has such a surface, and to the
    /// newest of that layer's, and only to one the user can see: a surface that has not drawn yet holds nothing.
    pub fn keyboard_grab(&self) -> Option<&ZwlrLayerShellV1LayerEntry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.mapped
                    && entry.keyboard == KeyboardInteractivity::Exclusive
                    && matches!(entry.layer, Layer::Top | Layer::Overlay)
            })
            .max_by_key(|(index, entry)| (band_of(entry.layer), *index))
            .map(|(_, entry)| entry)
    }

    /// The node of the layer surface whose own surface is `root`.
    pub fn node_of(&self, root: &WlSurface) -> Option<NodeId> {
        self.entry_of(root)?.node
    }

    /// The layer surface whose own surface is `root`.
    pub fn entry_of(&self, root: &WlSurface) -> Option<&ZwlrLayerShellV1LayerEntry> {
        self.entries.iter().find(|entry| entry.surface.wl_surface() == root)
    }

    /// The layer surface a node was made for.
    pub fn entry_of_node(&self, node: NodeId) -> Option<&ZwlrLayerShellV1LayerEntry> {
        self.entries.iter().find(|entry| entry.node == Some(node))
    }

    /// The surface the user focused by clicking it, while it is still mapped and still asks for focus on demand.
    pub fn focused_on_demand(&self) -> Option<WlSurface> {
        let surface = self.on_demand.as_ref()?;
        self.entry_of(surface)
            .filter(|entry| entry.mapped && entry.takes_focus_on_click())
            .map(|entry| entry.surface.wl_surface().clone())
    }

    /// The rectangle of one surface, for its popups.
    pub fn rect_of(&self, surface: &WlSurface) -> Option<Rect> {
        self.entry_of(surface).map(|entry| entry.rect)
    }
}

/// The rectangle a layer surface asks for on a monitor.
///
/// The protocol's arithmetic, stated once so a configure and a published rectangle
/// cannot disagree: an axis anchored to both edges is the space between them, an axis
/// anchored to one edge is the size the client asked for against that edge, and an
/// unanchored axis is centred.
pub fn place(monitor: Rect, state: &LayerSurfaceCachedState) -> Rect {
    let anchor = state.anchor;
    let margin = state.margin;
    let requested = state.size;
    let (x, width) = axis(
        monitor.x,
        i32::try_from(monitor.width).unwrap_or(i32::MAX),
        margin.left,
        margin.right,
        anchor.contains(Anchor::LEFT),
        anchor.contains(Anchor::RIGHT),
        requested.w,
    );
    let (y, height) = axis(
        monitor.y,
        i32::try_from(monitor.height).unwrap_or(i32::MAX),
        margin.top,
        margin.bottom,
        anchor.contains(Anchor::TOP),
        anchor.contains(Anchor::BOTTOM),
        requested.h,
    );
    Rect::new(x, y, span(width), span(height))
}

/// A computed length as a rectangle dimension, which is an unsigned width.
fn span(length: i32) -> u32 {
    u32::try_from(length).unwrap_or(0)
}

/// One axis of [`place`].
///
/// `start` and `end` are the edges of the monitor rectangle on this axis, and the two
/// anchors say which of them the surface is attached to.
fn axis(
    start: i32,
    length: i32,
    leading: i32,
    trailing: i32,
    anchored_start: bool,
    anchored_end: bool,
    requested: i32,
) -> (i32, i32) {
    match (anchored_start, anchored_end) {
        (true, true) => {
            let size = (length - leading - trailing).max(0);
            (start + leading, size)
        }
        (true, false) => (start + leading, requested.max(0)),
        (false, true) => (start + length - trailing - requested, requested.max(0)),
        // Neither anchor: the client's own size, centred, which is what a floating
        // widget or an on-screen display is.
        (false, false) => {
            let size = requested.max(0);
            (start + (length - size) / 2, size)
        }
    }
}

/// The size to configure a layer surface with.
///
/// An axis anchored to both edges is decided by the compositor — that is what a
/// client asks for when it sends zero — and every other axis is the client's own
/// answer, so it is echoed back unchanged.
pub fn configure_size(monitor: Rect, state: &LayerSurfaceCachedState) -> Size<i32, Logical> {
    let rect = place(monitor, state);
    Size::from((
        i32::try_from(rect.width).unwrap_or(i32::MAX),
        i32::try_from(rect.height).unwrap_or(i32::MAX),
    ))
}

/// Which edge an exclusive zone lies along, if the anchors make it a strip.
///
/// `set_exclusive_zone` makes a positive zone meaningful for a surface anchored to one edge, or to an edge and both edges
/// beside it: a top bar spanning the width, or a dock down the left side spanning the height. The zone lies along the
/// edge whose opposite is free. A surface in a corner reserves only along the edge it names with `set_exclusive_edge`
/// (smithay refuses one it is not anchored to); a corner with no edge named, two opposite edges, all four and none reserve
/// nothing.
pub fn reservation_edge(state: &LayerSurfaceCachedState) -> Option<Edge> {
    if !matches!(state.exclusive_zone, ExclusiveZone::Exclusive(_)) {
        return None;
    }
    let anchor = state.anchor;
    let edge = match anchor.bits().count_ones() {
        1 => anchor,
        // An edge and both edges beside it: the fourth is free, and the strip lies along its opposite.
        3 => opposite(anchor.complement())?,
        // A corner, not two opposite edges.
        2 if anchor != (Anchor::TOP | Anchor::BOTTOM) && anchor != (Anchor::LEFT | Anchor::RIGHT) => {
            state.exclusive_edge?
        }
        _ => return None,
    };
    edge_of(edge)
}

/// The anchor across the output from `anchor`, which is a single edge.
fn opposite(anchor: Anchor) -> Option<Anchor> {
    [
        (Anchor::TOP, Anchor::BOTTOM),
        (Anchor::BOTTOM, Anchor::TOP),
        (Anchor::LEFT, Anchor::RIGHT),
        (Anchor::RIGHT, Anchor::LEFT),
    ]
    .into_iter()
    .find(|(edge, _)| *edge == anchor)
    .map(|(_, across)| across)
}

/// The output edge of a single-edge anchor.
fn edge_of(anchor: Anchor) -> Option<Edge> {
    [
        (Anchor::TOP, Edge::Top),
        (Anchor::BOTTOM, Edge::Bottom),
        (Anchor::LEFT, Edge::Left),
        (Anchor::RIGHT, Edge::Right),
    ]
    .into_iter()
    .find(|(edge, _)| *edge == anchor)
    .map(|(_, edge)| edge)
}

/// The strip an exclusive zone of `amount` takes off its output's `edge`: the zone and the margin on that edge.
///
/// `set_margin` says "the exclusive zone includes the margin": a bar 6 pixels off the top with a zone of 32 keeps the top
/// 38 pixels free, so a maximised window starts below the bar and not under its last 6 pixels. A client states its zone
/// from its own edge (a bar's height, as Waybar and gtk-layer-shell set it) and leaves the margin on the anchored edge to
/// the compositor. Only that edge's margin counts: the margins along the other axis move the bar sideways and reserve
/// nothing. A negative margin larger than the zone reserves nothing.
pub fn zone_strip(amount: u32, edge: Option<Edge>, margin: Margins) -> Insets {
    let amount = i32::try_from(amount).unwrap_or(i32::MAX);
    let strip = |margin: i32| amount.saturating_add(margin).max(0);
    match edge {
        Some(Edge::Top) => Insets::new(strip(margin.top), 0, 0, 0),
        Some(Edge::Bottom) => Insets::new(0, 0, strip(margin.bottom), 0),
        Some(Edge::Left) => Insets::new(0, 0, 0, strip(margin.left)),
        Some(Edge::Right) => Insets::new(0, strip(margin.right), 0, 0),
        None => Insets::ZERO,
    }
}

/// The edges of an anchor, by the names the node publishes them under.
pub fn anchor_names(anchor: Anchor) -> Vec<String> {
    [
        (Anchor::TOP, "top"),
        (Anchor::BOTTOM, "bottom"),
        (Anchor::LEFT, "left"),
        (Anchor::RIGHT, "right"),
    ]
    .into_iter()
    .filter(|(edge, _)| anchor.contains(*edge))
    .map(|(_, name)| name.to_owned())
    .collect()
}

/// The composer's layer for the protocol's.
pub fn band_of(layer: Layer) -> LayerBand {
    match layer {
        Layer::Background => LayerBand::Background,
        Layer::Bottom => LayerBand::Bottom,
        Layer::Top => LayerBand::Top,
        Layer::Overlay => LayerBand::Overlay,
    }
}

/// The protocol's name for a layer, for a log line and an observation.
pub fn layer_name(layer: Layer) -> &'static str {
    band_of(layer).name()
}

/// The exclusive zone as the protocol states it: a positive amount, `0` neutral and
/// `-1` for a surface that does not care.
pub fn exclusive_value(zone: ExclusiveZone) -> i32 {
    i32::from(zone)
}

#[cfg(test)]
mod tests {
    use smithay::utils::Size;
    use smithay::wayland::shell::wlr_layer::{
        Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurfaceCachedState, Margins,
    };

    use gnoblin_types::{Insets, Rect};

    use super::{Edge, configure_size, place, reservation_edge, zone_strip};

    /// A 1024x768 monitor at the origin, which is the headless backend's only output.
    const MONITOR: Rect = Rect::new(0, 0, 1024, 768);

    fn state(size: (i32, i32), anchor: Anchor, exclusive: i32, margin: Margins) -> LayerSurfaceCachedState {
        LayerSurfaceCachedState {
            size: Size::from(size),
            anchor,
            exclusive_zone: ExclusiveZone::from(exclusive),
            margin,
            layer: Layer::Top,
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }
    }

    #[test]
    fn a_top_bar_anchored_to_both_sides_spans_the_monitor() {
        let bar = state(
            (0, 30),
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            30,
            Margins::default(),
        );
        assert_eq!(place(MONITOR, &bar), Rect::new(0, 0, 1024, 30));
        assert_eq!(configure_size(MONITOR, &bar), Size::from((1024, 30)));
    }

    #[test]
    fn a_left_dock_anchored_to_both_vertical_sides_spans_the_height() {
        let dock = state(
            (40, 0),
            Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT,
            40,
            Margins::default(),
        );
        assert_eq!(place(MONITOR, &dock), Rect::new(0, 0, 40, 768));
    }

    #[test]
    fn margins_move_and_shrink_a_bar() {
        let margins = Margins {
            top: 4,
            right: 8,
            bottom: 0,
            left: 12,
        };
        let bar = state((0, 24), Anchor::TOP | Anchor::LEFT | Anchor::RIGHT, 28, margins);
        assert_eq!(place(MONITOR, &bar), Rect::new(12, 4, 1004, 24));
        assert_eq!(configure_size(MONITOR, &bar), Size::from((1004, 24)));
    }

    #[test]
    fn an_unanchored_surface_is_centred_at_its_own_size() {
        let osd = state((200, 100), Anchor::empty(), -1, Margins::default());
        assert_eq!(place(MONITOR, &osd), Rect::new(412, 334, 200, 100));
    }

    #[test]
    fn one_anchored_edge_keeps_the_requested_size() {
        let bar = state((300, 24), Anchor::TOP | Anchor::LEFT, 24, Margins::default());
        assert_eq!(place(MONITOR, &bar), Rect::new(0, 0, 300, 24));
        let corner = state((300, 24), Anchor::BOTTOM | Anchor::RIGHT, 24, Margins::default());
        assert_eq!(place(MONITOR, &corner), Rect::new(724, 744, 300, 24));
    }

    #[test]
    fn an_exclusive_zone_needs_one_anchored_edge() {
        let top = state(
            (0, 30),
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            30,
            Margins::default(),
        );
        assert_eq!(reservation_edge(&top), Some(Edge::Top));
        // Anchored to both vertical edges: a band across the output, not a strip.
        let band = state((0, 0), Anchor::TOP | Anchor::BOTTOM, 30, Margins::default());
        assert_eq!(reservation_edge(&band), None);
        // Anchored to nothing: not against an edge at all.
        let floating = state((200, 100), Anchor::empty(), 30, Margins::default());
        assert_eq!(reservation_edge(&floating), None);
        // A neutral zone reserves nothing even when the anchor would allow it.
        let neutral = state((0, 30), Anchor::TOP, 0, Margins::default());
        assert_eq!(reservation_edge(&neutral), None);
        // "Do not care" is not a reservation either.
        let dont_care = state((0, 30), Anchor::TOP, -1, Margins::default());
        assert_eq!(reservation_edge(&dont_care), None);
        // Anchored to all four edges: the whole output, not a strip.
        let whole = state((0, 0), Anchor::all(), 30, Margins::default());
        assert_eq!(reservation_edge(&whole), None);
    }

    #[test]
    fn a_dock_down_one_side_reserves_along_that_side() {
        for (anchor, edge) in [
            (Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT, Edge::Left),
            (Anchor::TOP | Anchor::BOTTOM | Anchor::RIGHT, Edge::Right),
            (Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, Edge::Bottom),
            (Anchor::LEFT, Edge::Left),
            (Anchor::RIGHT, Edge::Right),
            (Anchor::BOTTOM, Edge::Bottom),
        ] {
            let dock = state((48, 48), anchor, 48, Margins::default());
            assert_eq!(reservation_edge(&dock), Some(edge), "anchored to {anchor:?}");
        }
    }

    #[test]
    fn a_corner_reserves_only_along_the_edge_it_names() {
        let mut corner = state((200, 40), Anchor::TOP | Anchor::RIGHT, 40, Margins::default());
        assert_eq!(reservation_edge(&corner), None, "a corner with no edge named");
        corner.exclusive_edge = Some(Anchor::TOP);
        assert_eq!(reservation_edge(&corner), Some(Edge::Top));
        corner.exclusive_edge = Some(Anchor::RIGHT);
        assert_eq!(reservation_edge(&corner), Some(Edge::Right));
        // Two opposite edges are a band whatever edge is named.
        let mut band = state((0, 0), Anchor::LEFT | Anchor::RIGHT, 40, Margins::default());
        band.exclusive_edge = Some(Anchor::LEFT);
        assert_eq!(reservation_edge(&band), None);
    }

    #[test]
    fn a_reserved_strip_is_the_zone_not_the_drawn_size() {
        let bar = state(
            (0, 30),
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            38,
            Margins::default(),
        );
        let entry_edge = reservation_edge(&bar);
        assert_eq!(entry_edge, Some(Edge::Top));
        // The zone is used as the client stated it rather than recomputed from the rectangle.
        assert_eq!(configure_size(MONITOR, &bar).h, 30);
        assert_eq!(zone_strip(38, entry_edge, bar.margin), Insets::new(38, 0, 0, 0));
    }

    #[test]
    fn a_strip_is_the_zone_and_the_margin_on_its_edge() {
        let margins = Margins {
            top: 6,
            right: 8,
            bottom: 10,
            left: 12,
        };
        // A top bar 6 pixels down with a zone of 32: the top 38 pixels are reserved. Its side margins reserve nothing.
        let bar = state((0, 32), Anchor::TOP | Anchor::LEFT | Anchor::RIGHT, 32, margins);
        assert_eq!(place(MONITOR, &bar), Rect::new(12, 6, 1004, 32));
        assert_eq!(
            zone_strip(32, reservation_edge(&bar), margins),
            Insets::new(38, 0, 0, 0)
        );
        // Each edge counts its own margin and no other.
        assert_eq!(zone_strip(56, Some(Edge::Bottom), margins), Insets::new(0, 0, 66, 0));
        assert_eq!(zone_strip(40, Some(Edge::Left), margins), Insets::new(0, 0, 0, 52));
        assert_eq!(zone_strip(40, Some(Edge::Right), margins), Insets::new(0, 48, 0, 0));
    }

    #[test]
    fn a_surface_anchored_to_opposite_edges_reserves_no_margin() {
        let margins = Margins {
            top: 6,
            right: 0,
            bottom: 6,
            left: 0,
        };
        // A band from the top edge to the bottom one is not a strip: neither its zone nor either margin is reserved, so the
        // two margins are not added to anything, once or twice.
        let band = state((0, 0), Anchor::TOP | Anchor::BOTTOM, 30, margins);
        assert_eq!(zone_strip(30, reservation_edge(&band), margins), Insets::ZERO);
        let whole = state((0, 0), Anchor::all(), 30, margins);
        assert_eq!(zone_strip(30, reservation_edge(&whole), margins), Insets::ZERO);
    }

    #[test]
    fn a_negative_margin_shrinks_the_strip_and_never_below_nothing() {
        let tucked = Margins {
            top: -4,
            ..Margins::default()
        };
        assert_eq!(zone_strip(30, Some(Edge::Top), tucked), Insets::new(26, 0, 0, 0));
        let off = Margins {
            top: -40,
            ..Margins::default()
        };
        assert_eq!(zone_strip(30, Some(Edge::Top), off), Insets::ZERO);
    }

    #[test]
    fn a_portion_of_the_monitor_places_a_layer_surface_in_its_own_origin() {
        let second = Rect::new(1024, 0, 800, 600);
        let bar = state(
            (0, 20),
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            20,
            Margins::default(),
        );
        assert_eq!(place(second, &bar), Rect::new(1024, 0, 800, 20));
    }
}
