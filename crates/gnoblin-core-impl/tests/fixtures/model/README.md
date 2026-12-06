# Model fixtures: listener order and the input matcher

The model and input scenarios of the earlier TypeScript library, frozen and laid out as
`crates/gnoblin-std-impl/tests/fixtures/reference/README.md` says. The `log` of each step is the order in which the model
called listeners and bindings. In the input scenarios a step also has `claim_calls` (what the plugin asked the seat to
claim) and `claims_held` (the claims live at the end of the step). A recorded message in the `diagnostics` keeps the path
the recording gave it.
