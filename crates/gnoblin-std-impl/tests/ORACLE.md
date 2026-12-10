# Golden fixtures and the test map

The fixtures record what the earlier TypeScript library did, as files the native std and core must match. They are
frozen: nothing records them again and no test rewrites them. A recorded string can still name a file of that library;
it is what the library said then.

One exception, by hand: the compositor no longer holds a dragged window inside the screen (the safe-areas plugin does), so the
rectangles of `tiling_pointer_move_resize.json` and `tiling_snap.json` after a drag past a screen edge are what the native
compositor leaves, and the first script puts the window back after its `dragged_off` step.

## How it works

A test reads a fixture through `gnoblin_testkit::oracle` (`Fixtures::read_json`, `Fixtures::read_bytes`), replays the
scenario over the real core, the real `libgnoblin-std` and the fake compositor, and compares what it finds with the
file. `Writes` turns the ops the native plugin sent into the form the fixtures hold.

| Directory                                           | Holds                                                                                              |
| --------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `crates/gnoblin-std-impl/tests/fixtures/reference/` | one JSON file per scenario: actions, log, transactions, tree snapshots; tiling and transition runs |
| `crates/gnoblin-core-impl/tests/fixtures/model/`    | listener call order, input matcher decisions and claims                                            |

The layout of a file is in each directory's `README.md`. Two rules make a recording comparable: time is an injected
manual clock, and a node the plugin made is named by the order it was made in (`n1`, `n2`...), so a native plugin that
numbers its nodes differently compares equal. Scratch paths are replaced by `<root>`, and every scenario ran with
`TZ=UTC`.

## Coverage

| Area                                                                       | Fixture                                                                                                      | What it holds                                                                                           |
| -------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------- |
| Tiling layouts, split drags, snap, swap, strip, arc, carousel, move/resize | `reference/tiling_*.json`, `examples_*.json`                                                                 | rectangle, tiled, visible, depth, rotation and scale of each window per step                            |
| Transitions, style writes, camera writes                                   | `reference/anim_style_transitions.json`, `transition_*.json`                                                 | timed and plain writes, easing samples, tween nodes, ownership, held and reversed transitions, refusals |
| Style cascade and refusals                                                 | `reference/style_*.json`                                                                                     | origins, copy-on-write, frozen snapshots, refusal messages, effects on the window node, shader filters  |
| Scene math, nodes, cameras, views, bindings                                | `reference/scene_*.json`                                                                                     | vector, ray, plane and pose tables, parsing and refusals, node and view writes, dependency tracking     |
| Object model listeners                                                     | `model/model_*.json`                                                                                         | order of object, collection and `gnoblin` listeners, lifecycle, hotplug, `find`, focus history, timers  |
| Input matcher                                                              | `model/input_*.json` and `reference/tiling_{binding_priority,directed_gesture,gesture_cancel_on_close}.json` | trigger grammar and refusals, claims, tiers, priority, decline, device claims, drags, gestures          |

## How a test matches a scenario

`tests/ui/rig.rs` is the shared replay rig. A test is a recorded scenario written as a plugin over the object protocol,
run with the same actions in the same order. After every step the rig compares:

- the step's `log` (what the scenario recorded with `rec`), equal;
- the plugin's nodes, whole: the fixture's writes are folded into the state they leave (class, parent, children in
  order, properties, and the compositor properties the writes touched), and the compositor must hold the same;
- the `trees` snapshots;
- what the library reported: how many lines, and the words after the last `: `.

What a step wrote on the way is not compared, so a native implementation may reach the same state by other writes. A
throwing closure is reported as `the callback failed`; the language's own words are not compared.

## Not covered

Core services (`session`, `process`, `idle`, `launches`, `dialogs`, authentication, virtual outputs, output config),
window policy, displays, XR, workspace slide, hot reload and node retirement have no recorded fixture. Their native
tests are written against the behaviour directly.
