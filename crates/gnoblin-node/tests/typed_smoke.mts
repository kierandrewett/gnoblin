// A TypeScript plugin's use of the package: `tsc --noEmit` checks it against the generated `index.d.ts`, and Node runs it with its
// type stripping, outside a plugin, where `main` fails with `not running as a plugin`.
//
// Run by `just node-sdk-smoke` from a directory whose node_modules holds the staged package.
import * as gnoblin from "gnoblin";

function plugin(g: gnoblin.Gnoblin): void {
    const workspace = new gnoblin.std.Workspace("main", { name: "Main" });
    g.log(`made ${workspace.name()}`);
}

// Calls the typings refuse. They never run; `tsc` fails if one of them type-checks, so the typings are not `any`.
function refused(g: gnoblin.Gnoblin): void {
    // @ts-expect-error a workspace's id is a string
    new gnoblin.std.Workspace(42);
    // @ts-expect-error the root has no such member
    g.noSuchMember();
}

gnoblin.exportFunction("typed-smoke::count", (_g, args) => args.length);

try {
    gnoblin.main(plugin);
    throw new Error("gnoblin.main started outside a plugin");
} catch (error) {
    if (!(error instanceof Error) || !error.message.startsWith("unavailable: not running as a plugin")) {
        throw error;
    }
    console.log(`gnoblin: a typed plugin loads the package; outside a plugin main fails: ${error.message}`);
}

void refused;
