// The key binding of example 51, a module of its own: `Super+m` gives the workspace the next layout of `LAYOUTS`.
import { std } from "gnoblin";

/** The layouts `Super+m` goes through, in order: the first is the workspace's to begin with. */
export const LAYOUTS = [
  { name: "grid", make: () => new std.GridLayout({ columns: 2 }) },
  { name: "monocle", make: () => new std.MonocleLayout() },
];

/** Binds `Super+m` on `keys` (an input context): each press gives `workspace` the next layout and tells `changed` its name. */
export function bindLayouts(keys, workspace, changed) {
  let shown = 0;
  keys.bind("Super+m", () => {
    shown = (shown + 1) % LAYOUTS.length;
    workspace.setLayout(LAYOUTS[shown].make());
    changed(LAYOUTS[shown].name);
    return true;
  });
}
