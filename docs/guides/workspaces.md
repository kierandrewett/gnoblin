# Workspaces

A workspace is an object with an id, a name and a layout. Your [shell file](/guides/configuration-files) declares the
workspaces you want, and keys and rules move between and into them. The file replaces the stock workspaces, so keep at least
one.

## Declare a workspace

This adds a workspace `dev` that tiles its windows in a master and a stack, with a 12 pixel gap between them and an 8 pixel
gap at the screen edge:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";
import { MasterStackLayout, Workspace } from "gnoblin-std";

gnoblin.workspaces.add(
    new Workspace("dev", {
        name: "Development",
        layout: new MasterStackLayout({ gap: 12 }),
        gaps: { outer: 8 },
    }),
);
```

```python
from gnoblin.std import Gaps, MasterStackLayout, Workspace, Workspaces

Workspaces.get().add(
    Workspace(
        "dev",
        name="Development",
        layout=MasterStackLayout(gap=12.0),
        gaps=Gaps(inner=0.0, outer=8.0),
    )
)
```

```rust
use gnoblin_core::Gnoblin;
use gnoblin_std::{Gaps, MasterStackLayout, MasterStackLayoutOptions, Workspace, WorkspaceOptions};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    let objects = g.objects()?.std()?;
    let layout = MasterStackLayout::new_with(
        &objects,
        MasterStackLayoutOptions {
            gap: Some(12.0),
            ..MasterStackLayoutOptions::default()
        },
    )?;
    let dev = Workspace::new_with(
        &objects,
        "dev",
        WorkspaceOptions {
            name: Some("Development".to_owned()),
            layout: Some(layout.as_layout()?),
            gaps: Some(Gaps {
                inner: 0.0,
                outer: 8.0,
            }),
        },
    )?;
    model.workspaces()?.add(&dev)?;
    Ok(())
}
```

:::

| Argument or option | Accepts                                | Default  | Effect                                                    |
| ------------------ | -------------------------------------- | -------- | --------------------------------------------------------- |
| id                 | A unique, non-empty string (required)  |          | The identity that code and keys refer to.                 |
| `name`             | A string                               | The id   | The label shown for the workspace.                        |
| `layout`           | A layout object                        | Floating | How the windows of the workspace are arranged.            |
| `gaps`             | `inner` and `outer`, in logical pixels | none     | The gap between windows and the gap at the screen's edge. |

A layout's own `gap` overrides the workspace's inner gap. The built-in layouts are:

- floating, the default, which leaves windows where they are;
- master and stack, with a `ratio` for the master's share;
- grid, monocle (one window at a time), dwindle, strip, arc and carousel.

Each is a class such as `MasterStackLayout`. Adding a workspace whose id is already in the list is refused. The first workspace
you add is shown when the shell starts.

The reference lists the layouts and every member: [Workspace](/reference/std/workspace),
[Workspaces](/reference/std/workspaces) and [Layout](/reference/std/types/workspace#layout).

## Switch and move

`workspace.show()` shows a workspace. `client.moveToWorkspace(workspace)` (`move_to_workspace` in Python and Rust) moves a window and
answers whether it moved. It does not move a fullscreen window or a dialog, so check the answer when the window must end up on the
workspace.

Look a workspace up with `Workspaces.get().byId(id)` (`by_id`), which answers nothing for an id you did not add. The
[Named workspaces](/recipes/named-workspaces) recipe binds Super+1 to Super+4 to show four workspaces and routes editor windows to
one. To place windows when they open, see [Window rules](/guides/window-rules#send-a-window-to-a-workspace).

## What the library does for you

- A focused window that closes hands the keyboard to its neighbour in the workspace (the next, else the previous; a dialog
  hands it to its parent), in every layout that has no `onClientRemoved` of its own.
- `Workspaces.get().remove(workspace)` moves the windows to the workspace before it (the one after, for the first) and shows
  that one where the removed one was shown. The last workspace is refused, and `remove` answers `false`.
- `workspace.walk(step)` moves the focus along the workspace's windows.
- Maximised, snapped and floating windows are refitted when a bar changes the work area.
- A reload keeps the desktop where you left it, in every language: which window is on which workspace, which workspace each
  monitor shows, where you left a floating window, its snap, and the rectangles that a maximised or fullscreen window
  returns to.
- A reload matches workspaces by id. A window stays on the workspace with its id and is not placed again. When the new shell
  does not declare a workspace, its windows go to the first one.
- With several monitors, each display chooses its own workspace: set `display.viewport.content = workspace` for each display
  you want to place. See [Monitors](/guides/monitors#mirror-or-span-monitors).
