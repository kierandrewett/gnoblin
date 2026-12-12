// What Node imports before a JavaScript or TypeScript plugin, so that a bare `gnoblin` names this package with no npm install
// and no node_modules beside the plugin.
//
// The session starts every program plugin with NODE_OPTIONS="--import=file://<this file>" (gnoblin_plugin_lookup's
// `program_environment`). NODE_PATH would reach `require` only: an ES module (`.mjs`, `.mts`, a `.js` or `.ts` file with
// `import`) resolves a bare specifier from node_modules alone. A resolve hook registered with `module.registerHooks` runs in
// the plugin's own thread, before any of its modules load, and answers for `import` and `require` alike; the asynchronous
// `module.register` would run the hook on a thread of its own, and an import map is not something Node reads. NODE_OPTIONS
// reaches Node however the plugin starts it (`node`, or a `#!/usr/bin/env node` line), where a flag on a command line would not.
import { registerHooks } from "node:module";

const entry = new URL("./index.js", import.meta.url).href;

registerHooks({
  resolve(specifier, context, nextResolve) {
    return specifier === "gnoblin" ? { url: entry, shortCircuit: true } : nextResolve(specifier, context);
  },
});
