// The tiling of example 52, a module of its own: where `count` windows go in an area, and the layout that places a
// workspace's windows there.
import type { Gnoblin, std } from "gnoblin";

/** At most this many windows stand side by side; more go into rows of up to this many. */
export const MAX_COLUMNS = 3;

/** A rectangle with every edge known, in logical pixels. */
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** What the library calls to place a workspace's windows (`std.Layout.implement` takes any object with `compute`). */
export interface Tiler {
  compute(g: Gnoblin, context: std.LayoutContext): std.LayoutPlacement[];
}

/**
 * Where `count` windows go in `area`, `gap` apart: one row of columns up to `MAX_COLUMNS` windows, then rows of up to
 * `MAX_COLUMNS` columns each, the last row's windows sharing its width. Every edge is floored to a whole pixel on its own.
 */
export function tile(count: number, area: Rect, gap: number): Rect[] {
  const rows = Math.ceil(count / MAX_COLUMNS);
  const height = (area.height - gap * (rows - 1)) / rows;
  const rects: Rect[] = [];
  for (let row = 0; row < rows; row++) {
    const columns = Math.min(MAX_COLUMNS, count - row * MAX_COLUMNS);
    const width = (area.width - gap * (columns - 1)) / columns;
    const top = Math.floor(area.y + row * (height + gap));
    const bottom = Math.floor(area.y + row * (height + gap) + height);
    for (let column = 0; column < columns; column++) {
      const left = Math.floor(area.x + column * (width + gap));
      const right = Math.floor(area.x + column * (width + gap) + width);
      rects.push({ x: left, y: top, width: right - left, height: bottom - top });
    }
  }
  return rects;
}

/** The workspace's area inside its outer gap. */
function inset(area: std.LayoutRect, outer: number): Rect {
  return {
    x: (area.x ?? 0) + outer,
    y: (area.y ?? 0) + outer,
    width: Math.max((area.width ?? 0) - 2 * outer, 0),
    height: Math.max((area.height ?? 0) - 2 * outer, 0),
  };
}

/** Columns, then rows: `tile` over the workspace's tiled windows, in its order. */
export const columnsThenRows: Tiler = {
  compute(_g, context) {
    const rects = tile(context.children.length, inset(context.area, context.outerGap ?? 0), context.innerGap ?? 0);
    return context.children.map((node, index) => ({ node, bounds: rects[index], tiled: true }));
  },
};
