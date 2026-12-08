"""The layouts of example 50, a module of its own: a tiling layout written in Python, and the chords that give the
workspace it or one of the std library's own layouts.

The library calls a layout whenever the workspace changes (a window joins or leaves, two swap places, the area changes)
and places the windows where it answers, so the plugin never moves a window itself.
"""

import math

from gnoblin import Gnoblin, std


class Columns:
    """Equal columns across the workspace, the newest on the right, each edge floored to a whole pixel on its own."""

    def compute(self, g: Gnoblin, context: std.LayoutContext) -> list[std.LayoutPlacement]:
        count = len(context.children)
        if count == 0:
            return []
        area = context.area
        outer = context.outer_gap or 0.0
        gap = context.inner_gap or 0.0
        top = math.floor(area.y + outer)
        bottom = math.floor(area.y + area.height - outer)
        width = max((area.width - 2 * outer - gap * (count - 1)) / count, 0.0)
        placements = []
        for index, client in enumerate(context.children):
            left = math.floor(area.x + outer + index * (width + gap))
            right = math.floor(area.x + outer + index * (width + gap) + width)
            bounds = std.LayoutRect(x=left, y=top, width=right - left, height=bottom - top)
            placements.append(std.LayoutPlacement(client, bounds=bounds, tiled=True))
        return placements


#: The layout each chord gives the workspace, by name, in the order of the chords. The first is the workspace's at start.
LAYOUTS = {
    "Super+1": ("columns", lambda: std.Layout.implement(Columns())),
    "Super+2": ("master-stack", lambda: std.MasterStackLayout(ratio=0.6)),
    "Super+3": ("grid", lambda: std.GridLayout(columns=2)),
    "Super+4": ("monocle", lambda: std.MonocleLayout()),
}

#: The name and maker of the layout a workspace starts with.
FIRST = next(iter(LAYOUTS.values()))
