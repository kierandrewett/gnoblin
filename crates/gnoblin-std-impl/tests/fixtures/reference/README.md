# Reference fixtures: what the TypeScript std did

Recorded from the TypeScript library before it was removed, and frozen (`../../ORACLE.md` is the map). Native code compares its output
with these files, and nothing rewrites them. The files keep what the library said when they were recorded, so a recorded message (in a
`log` or the `diagnostics`) can name a module of that library or the scenario's own TypeScript plugin file.

- `tiling_*.json`, `examples_*.json`, `anim_style_transitions.json`: the runs of scripts over the TypeScript std, which this crate's
  `objects.rs`, `policy_replay.rs`, `examples.rs` and `anim_style.rs` replay. `tiling_*` holds the script (the language of
  `gnoblin-core-impl/src/driver_script.rs`) and, for each `step`, the
  rectangle, `tiled`, `visible`, depth, rotation and scale of each window. `anim_style_transitions.json` holds the writes of each step, with
  the nodes the run made renamed by the order they were made.
- every other file is a scenario the TypeScript library ran: `world` (what the compositor held at boot), `source` (the
  TypeScript plugin's body), and `steps`. A step has `actions` (what the compositor did: open a window, press a key, advance the clock), `log`
  (what the script recorded with `rec`), `writes` (the transactions the plugin sent, one array each, an op per line), `diagnostics`, and
  after some steps `trees` (a snapshot of a subtree) and `paints` (the paint lists, whose bytes are in `../paint/`).
- A node the plugin made is `n1`, `n2`... in the order it made them. A paint list is shown as its decoded ops and its bytes in hex.
- Text measurement answers come from the scenario (`answer_measures`: 0.6 of the size a glyph, 1.2 a line), never from a font.
- Numbers the scenario computes itself (`scene_math`) are rounded to ten decimals; compare them within a tolerance.
