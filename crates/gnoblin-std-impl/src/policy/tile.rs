//! Snapping a window to a zone or a region: the one way a window is tiled, whoever asks (`client_state.snap_to`, `snap_to_region`, the
//! stock drop of a move at a screen edge, the keys of the `window-state` plugin).
//!
//! The snap is recorded and the window told its tiled edges as the state does ([`State::plan_snap`]); where the window goes is then
//! this module's: with `window_state.maximise_motion` on it grows or shrinks from where it is to its tile over the motion of a maximise
//! (`glide.rs`), else it is written at its tile at once.

use std::rc::Rc;

use gnoblin_core::host::Rect;
use gnoblin_object::{Fail, Res};

use super::glide;
use crate::nodes;
use crate::plugin_state::Tiling;
use crate::runtime::Runtime;
use crate::state::NodeId;

/// Tiles `client` to `tiling` of `area`, less its frame's room, and remembers where it floated. A maximised window floats first. Answers
/// whether the window was snapped: it is not when `edge_tiling` is off. A node that is not a live window is refused.
pub(crate) fn tile_client(
    rt: &Rc<Runtime>,
    client: NodeId,
    tiling: Tiling,
    area: &Rect,
    edge_tiling: bool,
) -> Res<bool> {
    // The window is taken from where it is drawn: a motion that plays ends here, and the plan reads the rectangle.
    glide::stop(rt, client);
    crate::events::open(rt.ctx).map_err(Fail::from)?;
    let plan = crate::table::mutate(rt.ctx, |st| {
        st.live_client(client)?;
        Ok(st.plan_snap(client, tiling, area, edge_tiling))
    })
    .map_err(Fail::from)?;
    let Some(plan) = plan else {
        return Ok(false);
    };
    if !glide::begin_tile(rt, client, plan.from, plan.target) {
        nodes::write_rect(&rt.g, client, &plan.target);
    }
    Ok(true)
}
