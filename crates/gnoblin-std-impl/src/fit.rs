//! Fitting a window to the work area it is in: after a workspace or output change. A maximised window fills the area, a snapped one
//! tiles to its zone again and a fullscreen window covers its output; a floating window stays where it is, and a window's frame keeps
//! its place when its size changes. This is `host/fitting.ts`.

use gnoblin_core::host::Rect;

use crate::desks::output_rect;
use crate::floating::shrink;
use crate::nodes;
use crate::state::{NodeId, State};

impl State {
    /// The output `client` is on: the one its workspace is shown on (for a span, the one that holds the middle of the client), or
    /// `None` while no output shows its workspace.
    fn output_of_client(&self, client: NodeId) -> Option<NodeId> {
        let desk = self
            .rec
            .get(&client)
            .and_then(|rec| rec.workspace)
            .and_then(|workspace| self.desk_showing(workspace))
            .and_then(|id| self.desk(id))?;
        let own = desk.output?;
        if desk.parked {
            return None;
        }
        let Some(spans) = &desk.spans else {
            return Some(own);
        };
        let rect = nodes::rect_of(&self.g, client);
        let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        Some(
            spans
                .iter()
                .copied()
                .find(|output| {
                    output_rect(&self.g, *output)
                        .is_some_and(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
                })
                .unwrap_or(own),
        )
    }

    /// The output rectangle `client` is on, or the primary output's when its workspace is on none.
    pub(crate) fn output_rect_of(&self, client: NodeId) -> Option<Rect> {
        match self.output_of_client(client) {
            Some(output) => output_rect(&self.g, output),
            None => self.primary_output().and_then(|output| output_rect(&self.g, output)),
        }
    }

    /// The work area of the output `client` is on, or the primary output's when its workspace is on none.
    pub(crate) fn work_area_of_client(&self, client: NodeId) -> Option<Rect> {
        match self.output_of_client(client) {
            Some(output) => self.area_of(output),
            None => self.screen_area(),
        }
    }

    /// A frame came, went or changed (a reload toggled decorations, or the plugin gave a client's frame another size): the content
    /// does not move by itself, so the rule is that the FRAME keeps its place: the content moves in by what the top and left gained
    /// and out by what they lost. A maximised window fills the area again, a snapped one tiles to its zone again, and the rectangles
    /// a window returns to move the same way, so they do not bring the old offset back. A fullscreen window is left alone and fitted
    /// when it leaves. Returns whether the frame changed since the client was last fitted, so a layout places its windows again. This
    /// is `followFrame` of `host/fitting.ts`.
    pub(crate) fn follow_frame(&mut self, client: NodeId, area: &Rect) -> bool {
        let g = self.g.clone();
        if nodes::flag(&g, client, "fullscreen") {
            return false;
        }
        let inset = self.inset_of(client);
        let Some(rec) = self.rec.get_mut(&client) else {
            return false;
        };
        let previous = rec.state.fit_to(inset);
        let Some(was) = previous else {
            return false;
        };
        if was == inset {
            return false;
        }
        let (dx, dy) = (inset.left - was.left, inset.top - was.top);
        let moved = |rect: &Rect| Rect::new(rect.x + dx, rect.y + dy, rect.width, rect.height);
        let mut floats = false;
        if let Some(rec) = self.rec.get_mut(&client) {
            rec.state.follow(moved);
            floats = rec.state.floating();
        }
        let tiling = self.snap_of(client).map(|snap| snap.tiling());
        if nodes::flag(&g, client, "maximised") {
            nodes::write_rect(&g, client, &shrink(area, &inset));
        } else if let Some(tiling) = tiling {
            self.snap_client(client, tiling, area, true, false);
        } else if !nodes::flag(&g, client, "tiled") || floats {
            let own = nodes::rect_of(&g, client);
            nodes::write_rect(&g, client, &moved(&own));
        }
        true
    }

    /// A layout placed `client`, a window that is fullscreen, as it places a new window: the place it chose is the one the window goes
    /// back to when it leaves fullscreen, and the window covers `cover` again.
    pub(crate) fn keep_covering(&mut self, client: NodeId, cover: &Rect) {
        let g = self.g.clone();
        let placed = nodes::rect_of(&g, client);
        if placed == *cover || !nodes::flag(&g, client, "fullscreen") {
            return;
        }
        if let Some(windowed) = self
            .rec
            .get_mut(&client)
            .and_then(|rec| rec.state.rests_mut().windowed.as_mut())
        {
            *windowed = Rect::new(placed.x, placed.y, windowed.width, windowed.height);
        }
        nodes::write_rect_all(&g, client, cover);
    }

    /// Fits a window to the work area it is now in: a maximised window fills it and a snapped one tiles to its zone again. A
    /// fullscreen window covers its output. A floating window is left where it is: nothing here keeps a window inside an area (a
    /// plugin that does, the bundled `safe-areas`, moves it).
    pub(crate) fn refit_client(&mut self, client: NodeId, area: &Rect) {
        let g = self.g.clone();
        if nodes::flag(&g, client, "fullscreen") {
            if let Some(output) = self.output_rect_of(client) {
                nodes::write_rect(&g, client, &output);
            }
            return;
        }
        let inset = self.inset_of(client);
        let tiling = self.snap_of(client).map(|snap| snap.tiling());
        if nodes::flag(&g, client, "maximised") {
            nodes::write_rect(&g, client, &shrink(area, &inset));
        } else if let Some(tiling) = tiling {
            self.snap_client(client, tiling, area, true, false);
        }
    }
}
