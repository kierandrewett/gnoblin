// A JavaScript program plugin, run in a real headless session by `just sdk-session-smoke`: it says it runs, answers an export, and
// a timer of the event loop runs after the plugin is ready.
const gnoblin = require("gnoblin");

gnoblin.exportFunction("js-smoke::count", (_g, args) => args.length);

gnoblin.main((g) => {
    g.log(`js-smoke: running as process ${process.pid}`);
    setTimeout(() => g.log("js-smoke: a timer of the event loop ran"), 200);
});
