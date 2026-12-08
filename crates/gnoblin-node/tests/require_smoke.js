// The addon outside a plugin: its classes load, and every call into the session fails with `not running as a plugin`.
//
// Run by `just node-sdk-smoke` with NODE_PATH naming the staged home (`target/debug/sdk/node`), the way a plugin's process finds the
// package. The addon needs no Gnoblin library: it reaches the session over the bridge, which a process started by hand does not have.
const assert = require("node:assert/strict");

const gnoblin = require("gnoblin");

assert.equal(typeof gnoblin.Client, "function");
assert.equal(typeof gnoblin.std.Workspace, "function");
assert.equal(typeof gnoblin.services.Power, "function");
assert.equal(gnoblin.std.SplitAxis.Horizontal, "horizontal");

let failure;
for (const call of [() => new gnoblin.std.Workspace("main"), () => gnoblin.main(() => {})]) {
    assert.throws(call, (error) => {
        assert.match(error.message, /^unavailable: not running as a plugin/);
        failure = error.message;
        return true;
    });
}

console.log(`gnoblin: std.Workspace loads; a call outside a plugin fails: ${failure}`);
