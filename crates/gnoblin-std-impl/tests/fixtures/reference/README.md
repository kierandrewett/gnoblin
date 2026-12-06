# Reference fixtures

Recorded from the earlier TypeScript library and frozen (`../../ORACLE.md` is the map). Native code compares its output
with these files, and nothing rewrites them. A recorded message (in a `log` or the `diagnostics`) can name a module of
that library or the scenario's own plugin file: it is what the library said then.

- `tiling_*.json`, `examples_*.json`, `anim_style_transitions.json`: runs of scripts, replayed by this crate's
  `objects.rs`, `policy_replay.rs`, `examples.rs` and `anim_style.rs`. `tiling_*` holds the script (the language of
  `gnoblin-core-impl/src/driver_script.rs`) and, for each `step`, the rectangle, `tiled`, `visible`, depth, rotation and
  scale of each window. `anim_style_transitions.json` holds the writes of each step.
- Every other file is a scenario: `world` (what the compositor held at boot), `source` (the plugin's body), and `steps`. A
  step has `actions` (what the compositor did: open a window, press a key, advance the clock), `log` (what the script
  recorded with `rec`), `writes` (the transactions the plugin sent, one op per line), `diagnostics`, and after some steps
  `trees` (a snapshot of a subtree).
- A node the plugin made is `n1`, `n2`... in the order it made them.
- Numbers the scenario computes itself (`scene_math.json`) are rounded to ten decimals; compare them within a tolerance.
