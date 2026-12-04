# Model fixtures: listener order and the input matcher

The model and input scenarios of the TypeScript library, recorded before it was removed and frozen, laid out as
`crates/gnoblin-std-impl/tests/fixtures/reference/README.md` says. The `log` of each step is the order in which the TypeScript model
called listeners and bindings. In the input scenarios a step also has `claim_calls` (what the plugin asked the seat to claim) and
`claims_held` (the claims live at the end of the step). A recorded message in the `diagnostics` keeps the path the TypeScript run gave
it, the scenario's own plugin file included.
