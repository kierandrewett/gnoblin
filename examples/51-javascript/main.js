// Example 51: a JavaScript plugin written as ES modules.
//
//     javascript {
//         path "/path/to/examples/51-javascript"
//     }
//
// The plugin is this directory: the session runs it with `node` (`main` of its package.json), and a bare `import ... from
// "gnoblin"` finds the SDK the session installs, with no npm install and no node_modules here. A relative import reads a
// module of this directory (`keys.js`).
//
// - One workspace, `main`, with a gap of 8 between tiles and 16 to the screen's edge, tiles its windows in a grid of two
//   columns, one of the library's own layouts.
// - `Super+m` switches it between the grid and a monocle (`keys.js`).
// - A listener on the windows says where each one opens; the export `javascript::layout` answers the layout's name.
//
// Every line it logs starts with `javascript:`. Saving any file of the directory reloads the plugin.
import { exportFunction, main, std } from "gnoblin";

import { LAYOUTS, bindLayouts } from "./keys.js";

let layout = LAYOUTS[0].name;

exportFunction("javascript::layout", () => layout);

main((g) => {
  // A workspace outlives the generation that made it: a reload finds the one the plugin made before.
  const workspaces = std.Workspaces.get();
  let workspace = workspaces.byId("main");
  if (!workspace) {
    workspace = new std.Workspace("main", { name: "Main" });
    workspaces.add(workspace);
  }
  workspace.setGaps({ inner: 8, outer: 16 });
  workspace.setLayout(LAYOUTS[0].make());
  std.FocusPolicy.get().start();

  bindLayouts(g.input().primary(), workspace, (name) => {
    layout = name;
    g.log(`javascript: the layout is ${name}`);
  });

  g.onClientCreated((g, client) => g.log(`javascript: ${client.appId()} opened on ${workspace.id()}`));
  g.log(`javascript: running as process ${process.pid} with the layout ${layout}`);
});
