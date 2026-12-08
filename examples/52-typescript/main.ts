// Example 52: a TypeScript plugin with types, in two modules, with no build step.
//
//     typescript {
//         path "/path/to/examples/52-typescript"
//     }
//
// The plugin is this directory: the session runs it with `node` (`main` of its package.json), which strips the types of a
// `.ts` file as it loads it. No compiler runs and nothing is written. `gnoblin` is found as in example 51, and its types are
// the SDK's `index.d.ts`: `tsc -p tsconfig.json` checks the plugin against them (see the README).
//
// - One workspace, `main`, tiles its windows with `columnsThenRows` (`tiles.ts`): side by side up to three windows, then
//   in rows.
// - `Super+t` puts the window that has the keyboard first.
// - A listener on the windows says where each one opens; the export `typescript::columns` answers `MAX_COLUMNS`.
//
// Every line it logs starts with `typescript:`. Saving any file of the directory reloads the plugin.
import { type BindingEvent, type Gnoblin, exportFunction, main, std } from "gnoblin";

import { MAX_COLUMNS, columnsThenRows } from "./tiles.ts";

exportFunction("typescript::columns", (): number => MAX_COLUMNS);

/** `Super+t`: the window that has the keyboard trades places with the first window of `workspace`. */
function toFront(workspace: std.Workspace): (g: Gnoblin, event: BindingEvent) => boolean {
  return (g) => {
    const clients = workspace.clients();
    const members = clients?.members() ?? [];
    const focused = members.find((client) => client.focused());
    if (clients && focused && members[0] && focused.id() !== members[0].id()) {
      clients.swap(focused, members[0]);
      g.log(`typescript: ${focused.appId()} is first`);
    }
    return true;
  };
}

main((g: Gnoblin) => {
  // A workspace outlives the generation that made it: a reload finds the one the plugin made before.
  const workspaces = std.Workspaces.get();
  let workspace = workspaces.byId("main");
  if (!workspace) {
    workspace = new std.Workspace("main", { name: "Main" });
    workspaces.add(workspace);
  }
  workspace.setGaps({ inner: 10, outer: 20 });
  workspace.setLayout(std.Layout.implement(columnsThenRows));
  std.FocusPolicy.get().start();
  g.input().primary().bind("Super+t", toFront(workspace));
  g.onClientCreated((g, client) => g.log(`typescript: ${client.appId()} opened, at most ${MAX_COLUMNS} columns`));
  g.log(`typescript: running with at most ${MAX_COLUMNS} columns`);
});
