// A TypeScript program plugin, run in a real headless session by `just sdk-session-smoke` with Node's type stripping: it says it
// runs, answers an export, and a timer of the event loop runs after the plugin is ready.
import * as gnoblin from "gnoblin";

gnoblin.exportFunction("ts-smoke::count", (_g: gnoblin.Gnoblin, args: Array<unknown>) => args.length);

gnoblin.main((g: gnoblin.Gnoblin) => {
    g.log(`ts-smoke: running as process ${process.pid}`);
    setTimeout(() => g.log("ts-smoke: a timer of the event loop ran"), 200);
});
