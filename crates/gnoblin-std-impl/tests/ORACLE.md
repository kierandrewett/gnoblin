# Native std port: golden fixtures and the test map

The fixtures record what the TypeScript library did before it was removed, as files the native std and core match. They are
frozen: nothing records them again, and no test rewrites them. A recorded string can still name a file of that library (a module
path in it, or the TypeScript plugin file of a scenario in an error message); it is what the library said then.

## 1. How it works

A native test reads a committed fixture through `gnoblin_testkit::oracle` (`Fixtures::read_json`, `Fixtures::read_bytes`), replays
the scenario over the real core, the real `libgnoblin-std` and the fake compositor, and compares what it finds with the file.
`Writes` turns the ops the native plugin sent into the form the fixtures hold.

| Directory                                           | Recorded from                                                                                 | Holds                                                                  |
| --------------------------------------------------- | --------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| `crates/gnoblin-std-impl/tests/fixtures/reference/` | the TypeScript library's scenarios and its runs of the tiling, example and transition scripts | one JSON file per scenario: actions, log, transactions, tree snapshots |
| `crates/gnoblin-core-impl/tests/fixtures/model/`    | the TypeScript model and input scenarios                                                      | listener call order, input matcher decisions and claims                |

The layout of a file is in the `README.md` of each directory. Two rules made a recording stable: time was an injected manual clock, and
a node the plugin made is named by the order it was made in, so a native plugin that numbers its nodes differently compares equal. A
scenario's scratch directory was replaced (`<root>`), a module path of the library was written from the library's root on (the checkout's
own path is dropped), and every scenario ran with `TZ=UTC` and the clock fixed.

## 2. Coverage

| Area (TypeScript module)                                                                                                | Fixture                                                                                                          | What it holds                                                                                                                                                               | Lane that matches it      |
| ----------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------- |
| Tiling layouts, split drags, snap, swap, strip, arc, carousel, move/resize drags (`layouts/*`, `bindings/*`, `snap.ts`) | `reference/tiling_*.json` (18), `examples_*.json` (2)                                                            | rectangle, tiled, visible, depth, rotation, scale of each window per step                                                                                                   | NpStdObjects, NpStdPolicy |
| Transitions, style writes, camera writes (`transition/*`, `style/*`, `scene/*`)                                         | `reference/anim_style_transitions.json`, `transition_*.json` (10)                                                | timed and plain writes, easing samples, tween nodes, ownership, held and reversed transitions, refusals                                                                     | NpStdStyle                |
| Style cascade and refusals (`style/*`)                                                                                  | `reference/style_*.json` (10)                                                                                    | origins, copy-on-write, frozen snapshots, every refusal message, effects on the window node, shader filters with the seat property true, false and absent (absent means on) | NpStdStyle                |
| Scene math, nodes, cameras, views, bindings (`gnoblin/math/*`, `scene/*`, `properties.ts`)                              | `reference/scene_*.json` (10)                                                                                    | vector, ray, plane, pose tables (rounded to ten decimals), parsing and refusals, node and view writes, camera defaults, binding dependency tracking                         | NpStdScene                |
| Object model listeners (`host/*`, `subscriptions.ts`, `session/*`)                                                      | `model/model_*.json` (13)                                                                                        | order of object, collection and `gnoblin` listeners for 10 client and 4 output events, lifecycle, hotplug, `where`, `find`, focus history, timers, dead objects             | NpCoreModel               |
| Input matcher (`bindings/*`, `input/*`)                                                                                 | `model/input_*.json` (3) and `reference/tiling_{binding_priority,directed_gesture,gesture_cancel_on_close}.json` | trigger grammar and refusals, claims, tiers, priority, decline, device claims, drags, gestures, cancel on close                                                             | NpCoreInput               |

### 2.1 How a native lane matches a scenario

`crates/gnoblin-std-impl/tests/ui/rig.rs` is the replay rig the lanes share. A test is a recorded scenario written as a plugin over the
object protocol, run in this process over the real core, the real `libgnoblin-std` and the fake compositor, with the same actions in the
same order. After every step the rig holds the native run against the fixture:

- the step's `log` (what the scenario recorded with `rec`), equal;
- the plugin's nodes, whole: the fixture's writes are folded into the state they leave (class, parent, children in order, properties, and the
  compositor's own properties the writes touched, such as the seat's `focus`), and the compositor must hold the same;
- the snapshots `trees`;
- what the library reported: how many lines, and what went wrong (the words after the last `: `).

What a step wrote on the way is not compared. A throwing closure is reported by the library as `the callback failed`; the language's own
words are the runtime's.

## 3. Not covered, and why

- **Core services** (`session`, `process`, `idle`, `launches`, `dialogs`, `authentication`, virtual outputs, output config). The TypeScript
  library's own tests were their reference; no fixture is recorded.
- **Window policy** (`focus.ts`, `window_state.ts`, `reposition.ts`), **displays**, **XR**, **workspace slide**, **hot reload and claim
  handover**. The TypeScript library's `stock_focus`, `window_policy`, `client_requests`, `reposition`, `displays`, `xr` and `input` (reload)
  tests are the cases the native tests replay; only the tiling fixtures above record policy results.
- **Reload and retirement behaviour of nodes** (`lock` retire).
