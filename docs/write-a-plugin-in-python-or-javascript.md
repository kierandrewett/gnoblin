# Write a plugin in Python, JavaScript or TypeScript

A plugin can be a Python, JavaScript or TypeScript program. Gnoblin starts it as a process of its own, serves it the same
plugin API a Rust plugin gets, and starts it again when one of its files changes. A program that crashes ends its own
process, not your session.

Read [Write a plugin](/write-a-plugin) first: the objects, events and settings are the same in every language. This
page shows what differs.

## Before you start

You need `python3` for a Python plugin and `node` for a JavaScript or TypeScript plugin. You do not install anything
else. Gnoblin ships the `gnoblin` module for Python and the `gnoblin` package for Node, and
puts them on the path of every plugin it starts. There is no pip or npm step, and no `node_modules` in your plugin's
folder.

In a source tree, build them with `just sdks`.

## Make the plugin

A plugin is a file or a folder:

| Plugin                                            | Gnoblin runs it with                    |
| ------------------------------------------------- | --------------------------------------- |
| `myplugin.py`                                     | `python3`                               |
| `myplugin/` with a `__main__.py`                  | `python3`, which runs the `__main__.py` |
| `myplugin.js`, `.mjs`, `.ts` or `.mts`            | `node`                                  |
| `myplugin/` with a `package.json`                 | `node`, which runs the package's `main` |
| Any file with a `#!` line and its execute bit set | what the `#!` line says                 |

A folder lets your plugin import its own modules, and every file in it is watched: saving any of them reloads the plugin.

Put the plugin in `~/.config/gnoblin/plugins/` and turn it on in `config.kdl` with a block of its name:

```kdl
myplugin {
}
```

Or keep it anywhere and give its block a `path`:

```kdl
myplugin {
    path "~/src/myplugin"
}
```

## Write it in Python

`@gnoblin.main` marks the function Gnoblin runs when the plugin starts. Put it last in the file: it returns only when
the plugin stops. This plugin from `examples/50-python-std` makes a workspace, gives it a layout and binds a key:

```python
import gnoblin
from gnoblin import Gnoblin, std


@gnoblin.main
def plugin(g: Gnoblin) -> None:
    workspaces = std.Workspaces.get()
    workspace = workspaces.by_id("main")
    if workspace is None:
        workspace = std.Workspace("main", name="Main")
        workspaces.add(workspace)
    workspace.set_gaps(std.Gaps(inner=10.0, outer=20.0))
    workspace.set_layout(std.MasterStackLayout(ratio=0.6))

    def grid(g: Gnoblin, event: gnoblin.BindingEvent) -> bool:
        workspace.set_layout(std.GridLayout(columns=2))
        return True

    g.input().primary().bind("Super+3", grid)
    g.log("python-std: running")
```

A workspace outlives the plugin that made it, so a plugin that reloads finds its workspace with `by_id` instead of
making a second one.

The names are the Rust API's names. A property is a method: `client.app_id()` reads it and `client.set_bounds(...)`
writes it. A key binding's function gets the root and the event, and returns `True` when it handled the key.

### A layout in Python

A layout is an object with a `compute` method. Gnoblin calls it whenever the workspace changes and places each window
where it answers. This is the layout of `examples/50-python-std/layouts.py`, cut down:

```python
class Columns:
    def compute(self, g: Gnoblin, context: std.LayoutContext) -> list[std.LayoutPlacement]:
        count = len(context.children)
        area = context.area
        width = area.width / max(count, 1)
        placements = []
        for index, client in enumerate(context.children):
            bounds = std.LayoutRect(x=area.x + index * width, y=area.y, width=width, height=area.height)
            placements.append(std.LayoutPlacement(client, bounds=bounds, tiled=True))
        return placements


workspace.set_layout(std.Layout.implement(Columns()))
```

Gnoblin waits for your layout's answer for a short time, as it would for a layout in Rust. If your plugin does not
answer in time, the windows stay where they are and Gnoblin asks again.

### Export a function

```python
@gnoblin.export("python-std::layout")
def layout_name(g: Gnoblin) -> str:
    return "columns"
```

Call it with `gnoblinctl plugin call python-std::layout`, or from a key in `config.kdl` with `call`.

### An `async` plugin

Write the main function as `async def` and the plugin runs on an asyncio event loop, so your own tasks and timers run
beside Gnoblin's callbacks.

## Write it in JavaScript

Import `gnoblin` as an ES module and pass your main function to `main`. This is `examples/51-javascript/main.js`, cut
down:

```javascript
import { exportFunction, main, std } from "gnoblin";

import { bindLayouts } from "./keys.js";

exportFunction("javascript::layout", () => "grid");

main((g) => {
    const workspace = new std.Workspace("main", { name: "Main", layout: new std.GridLayout({ columns: 2 }) });
    std.Workspaces.get().add(workspace);
    bindLayouts(g.input().primary(), workspace);
    g.log(`javascript: running as process ${process.pid}`);
});
```

`main` returns at once. Your timers and promises run on Node's event loop, between Gnoblin's callbacks.

- Members are spelled in camel case: `client.appId()`, `workspace.setLayout(...)`.
- Python's `gnoblin.export` is `exportFunction`, because `export` is a reserved word in JavaScript.

`require("gnoblin")` works too, in a CommonJS file.

## Write it in TypeScript

Node runs TypeScript as it is: it removes the types when it loads a `.ts` file. Nothing is compiled and nothing is
written. Import your own modules with their `.ts` names. This is `examples/52-typescript/main.ts`, cut down:

```ts
import { type Gnoblin, main, std } from "gnoblin";

import { MAX_COLUMNS, columnsThenRows } from "./tiles.ts";

main((g: Gnoblin) => {
    const workspace = new std.Workspace("main", { name: "Main", layout: std.Layout.implement(columnsThenRows) });
    std.Workspaces.get().add(workspace);
    g.log(`typescript: running with at most ${MAX_COLUMNS} columns`);
});
```

Use only TypeScript that Node can remove: types, interfaces and `import type`. An `enum`, a `namespace` or a
parameter property needs a compiler, and Node refuses it.

To check your types, point `tsc` at the package's `index.d.ts`, with Node's own typings (`@types/node`) installed. `examples/52-typescript/tsconfig.json` has the
settings; add a `paths` entry that maps `gnoblin` to `<libdir>/gnoblin/node/gnoblin/index.d.ts` and run
`tsc -p tsconfig.json`.

## A key binding with state

`examples/53-python-binding` binds `Super+r` to start resizing a window. While a resize runs it binds the arrow keys,
`Return` and `Escape`, and it unbinds them when the resize ends, so outside a resize the keys reach your windows:

```python
def start(self, g: Gnoblin, event: gnoblin.BindingEvent) -> bool:
    context = g.input().primary()
    for key, (dw, dh) in ARROWS.items():
        self.keys.append(context.bind(key, self.grow(dw, dh)))
    self.keys.append(context.bind("Escape", self.end(keep=False)))
    return True
```

`binding.unbind()` gives a key back.

## Reload while you edit

Save a file of your plugin and it reloads. The new version starts in a new process beside the one that runs, takes over
when it is ready, and the old one stops. Your windows stay open. The old version's key bindings, listeners and exports
go with it, so nothing runs twice.

If the new version fails to start, for example because of a syntax error, the old version keeps running and the log
says why. Fix the file and save it again.

## When it fails

`gnoblinctl plugin list` shows each plugin's kind (`python` or `node`) and its state. A plugin whose main function
raises an exception is `crashed`, and the session's log has its traceback. Gnoblin starts it again after a short wait,
and gives up after it crashes three times in 30 seconds. Saving the file starts it again.

A plugin that stops answering, for example one stuck in a loop, misses Gnoblin's deadlines. After three misses in 30
seconds Gnoblin stops it as hung. Your session keeps running either way.

## Next steps

- The examples: `examples/50-python-std` to `examples/53-python-binding`, listed in `examples/README.md`.
- [Write a plugin](/write-a-plugin) for the objects, events and settings the API has.
