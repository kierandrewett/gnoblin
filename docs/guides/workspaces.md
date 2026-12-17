# Workspaces

The bundled `workspace-switcher` [plugin](/plugins#bundled-plugins) makes the workspaces that its block of
[config.kdl](/guides/configuration-files) declares, in the order it declares them. There are no default workspaces.

With no `workspace` in the block, or with the plugin off, there is no workspace: none is listed to a panel or to
`gnoblinctl workspace list`, and `Super+1` to `Super+9` switch nothing. Windows still open and are placed as usual.

## Declare the workspaces

```kdl
// ~/.config/gnoblin/config.kdl
workspace-switcher {
    workspace "web" {
        name "Web"
    }
    workspace "code" {
        name "Code"
        layout "master-stack"
        inner-gap 12
        outer-gap 8
    }
    workspace "chat" {
        name "Chat"
        output "DP-2"
    }
}
```

Each `workspace` node is one workspace:

| Setting     | Accepted values                                                                 | Default      |
| ----------- | ------------------------------------------------------------------------------- | ------------ |
| id          | The key after `workspace`: 1 to 64 letters, digits, dots, underscores or dashes | none         |
| `name`      | The name shown for it: 1 to 80 characters                                       | the id       |
| `layout`    | `floating`, `strip`, `master-stack`, `grid`, `monocle`, `dwindle`               | `floating`   |
| `inner-gap` | Pixels between windows, 0 to 1000                                               | the layout's |
| `outer-gap` | Pixels at the screen edge, 0 to 1000                                            | the layout's |
| `output`    | The connector of the monitor that shows the workspace when the plugin starts    | none         |

- The id is what rules, scripts and `gnoblinctl workspace list` use to name the workspace. The id starts with a letter or
  a digit.
- Write a workspace with no settings on one line, `workspace "chat"`, and one with settings as a block,
  `workspace "web" { name "Web" }`. The lines of one file are kept in order. The bare `workspace` lines of a later file
  (or of the lines after an `include`) replace the bare lines written before them; a block merges with the block of the
  same id in any file. See [How plugin sections merge](/guides/configuration-files#how-plugin-sections-merge).
- A mistake is logged with its file and line. A wrong value keeps that setting's default, a `workspace` with no valid id
  is left out, and an id written twice keeps the first one.
- Saving the file applies the block at once: a workspace new to the block is made, and each one it declares gets the
  name, layout and gaps it says. A workspace you remove from the block stays, with its windows.
- When the plugin starts, a workspace that already has one of the ids (another plugin made it, or the session kept it
  while the plugin was off) is used as it is.
- A connector that is not connected when the plugin starts is logged, and the workspace is shown where it would be with
  no `output`.
- A tiling layout tells each window it places that it is tiled, so a terminal fills its tile instead of rounding its
  size down to whole character cells.

The core `workspaces` section of earlier versions is a removed section: it is logged as a warning that names the
`workspace-switcher` block, and does nothing. Move its `workspace` nodes into the block as they are.

## Switch workspaces

| Input                                   | What it does                                                                                   |
| --------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `Super+1` to `Super+9`                  | Shows the workspace at that position, in the order the block declares them                     |
| A three-finger swipe                    | Slides to the next or the previous workspace                                                   |
| `Super+Ctrl` and a left drag            | Turns the workspaces as a [cube](#turn-the-workspaces-as-a-cube), when the `cube` plugin is on |
| The window menu's **Move to workspace** | Moves the window to another workspace                                                          |

The `workspace-switcher` plugin binds the keys and the `workspace-slide` plugin the swipe. Turn either off with
`workspace-switcher false` or `workspace-slide false` in `config.kdl`.

A key past the last declared workspace does nothing, so with three workspaces `Super+4` to `Super+9` are free for
[shortcuts](/guides/shortcuts) of your own. A workspace you remove from the block stays, but no key reaches it.

Switching shows the new workspace with a slide of a quarter of a second, and hides the other workspace's windows completely:
nothing of them is drawn and they take no pointer input until you come back.

The keyboard goes with you: to the window you used last on the workspace you switch to, or to no window when that
workspace is empty. A window kept on every workspace (a `sticky` [window rule](/guides/window-rules)) that had the
keyboard keeps it.

### Workspace keys

The `workspace-switcher` plugin also exports functions that a [shortcut](/guides/shortcuts) binds to a key with `call`:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    previous binding="Super+Control+Left" call="workspace-switcher::previous"
    next binding="Super+Control+Right" call="workspace-switcher::next"
    move-1 binding="Super+Shift+1" call="workspace-switcher::move-to 1"
    move-2 binding="Super+Shift+2" call="workspace-switcher::move-to 2"
    take-next binding="Super+Control+Shift+Right" call="workspace-switcher::move-next follow"
    take-previous binding="Super+Control+Shift+Left" call="workspace-switcher::move-previous follow"
}
```

| Function                            | What it does                                                                    |
| ----------------------------------- | ------------------------------------------------------------------------------- |
| `workspace-switcher::next`          | Shows the declared workspace after the one the monitor under the pointer shows  |
| `workspace-switcher::previous`      | Shows the declared workspace before it                                          |
| `workspace-switcher::go-to N`       | Shows the workspace at position `N`, as `Super+N` does                          |
| `workspace-switcher::move-to N`     | Moves the window that has the keyboard to the workspace at position `N`         |
| `workspace-switcher::move-next`     | Moves that window to the declared workspace after the one it is on              |
| `workspace-switcher::move-previous` | Moves that window to the declared workspace before the one it is on             |
| `workspace-switcher::focus-left`    | Gives the keyboard to the column left of the focused one on a `strip` workspace |
| `workspace-switcher::focus-right`   | Gives the keyboard to the column right of it                                    |

- Positions count from 1 in the order the block declares the workspaces.
- The move functions take a last argument `follow`: the window moves, its workspace is shown, and the window keeps the
  keyboard. Without it you stay where you are.
- Nothing wraps round: past the last or the first workspace, the function does nothing.
- On a workspace whose layout is not `strip`, `focus-left` and `focus-right` do nothing.
- Each answers what it did, which `gnoblinctl plugin call workspace-switcher::next` prints.

## Turn the workspaces as a cube

The bundled `cube` plugin shows the workspaces as the faces of a cube. It is off until you turn it on:

```kdl
cube {
    fov 50          // the view's vertical angle, 10 to 150 degrees
    duration 300    // how long it settles on a face after you let go, 0 to 5000 ms
    depth 0.4       // how far it moves away while it turns, 0 to 4 monitor widths
}
```

Hold `Super+Ctrl` and drag with the left button on a monitor. Each declared workspace is one face, in the order the block
declares them, and each face shows that workspace's windows as they are.

Dragging across the monitor's width turns one face: right brings the workspace before into view, left the one after,
round the end of the list. Let go and the cube settles on the nearest face and shows that workspace. With reduced motion
it settles at once.

- A face shows each window as the monitor does: its titlebar, rounded corners, shadow and border. The software renderer
  draws them without the shadow, the border and the rounded corners.
- With one workspace the drag does nothing.
- Turn it off with `cube false`, or remove its block.

## Several monitors

`Super+1` to `Super+9` act on the monitor under the pointer. When the workspace you ask for is already shown on another
monitor, it stays there and the keyboard moves to that monitor. Nothing swaps, so each monitor keeps what it shows. The
keyboard moves because the bundled `window-state` plugin runs the focus policy; without it, the keyboard stays where it is.

## Workspaces in a plugin

Until a plugin adds a workspace, the std library keeps one internal workspace, `desktop`, so a window has somewhere to
go. It is never listed: a panel, `gnoblinctl` and the seat's workspace properties do not show it. The first workspace a
plugin adds replaces it and takes its windows.

A [plugin](/write-a-plugin) declares its own workspaces in code, each with a layout. This
adds a workspace `dev` that tiles its windows in a master and a stack, with a 12 pixel gap between them and an 8 pixel gap
at the screen edge:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Gaps, MasterStackLayout, MasterStackLayoutOptions, Workspace, WorkspaceOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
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
you add is shown when the plugin starts. With `workspace-switcher false` in `config.kdl`, the workspaces your plugin adds
are the only ones.

The reference lists the layouts and every member: [Workspace](/reference/std/workspace),
[Workspaces](/reference/std/workspaces) and [Layout](/reference/std/types/workspace#layout).

### Switch and move

`workspace.show()` shows a workspace. `client.move_to_workspace(workspace)` moves a window and answers whether it moved. It
does not move a fullscreen window or a dialog, so check the answer when the window must end up on the workspace.

Look a workspace up with `by_id(id)`, which answers nothing for an id you did not add. The
[Named workspaces](/recipes/named-workspaces) recipe binds Super+1 to Super+4 to show four workspaces and routes editor
windows to one. To place windows when they open, see the `workspace` setting in [Window rules](/guides/window-rules#settings).

### What the library does for you

- Removing a workspace moves its windows to the workspace before it (the one after, for the first) and shows that one where
  the removed one was shown. The last workspace is refused, and `remove` answers `false`.
- `workspace.walk(step)` moves the focus along the workspace's windows.
- While a plugin runs the focus policy (the bundled `window-state` plugin does), the library moves the keyboard in the
  cases below. With no plugin running the policy, none of them move the keyboard.
    - A focused window that closes hands the keyboard to its neighbour in the workspace (the next, else the previous; a
      dialog hands it to its parent), in every layout that has no `on_client_removed` of its own. The strip hands it to
      the next column, else the previous one.
    - Showing a workspace another monitor already shows gives that monitor's topmost window the keyboard.
    - A focused window moved to a workspace on no monitor, or on another monitor, hands the keyboard to the first window
      left on its old workspace.
    - When the last monitor goes, the window on it that had the keyboard loses it.
    - A monitor that comes back to a workspace that waited hidden gives its first window the keyboard when no window has
      it.
- Maximised and snapped windows are refitted when the work area changes, as when a bar appears with the
  [safe-areas](/guides/safe-areas) plugin on. That plugin also moves floating windows back inside.
- A reload keeps the desktop where you left it: which window is on which workspace, which workspace each monitor shows,
  where you left a floating window, its snap, and the rectangles that a maximised or fullscreen window returns to.
- A floating window that an app hides and shows again goes back where you left it, at the size the app gives it. A dialog
  is centred in its parent again instead, and a window whose place is on no monitor any more is placed like a new one.
- A reload matches workspaces by id. A window stays on the workspace with its id and is not placed again. When the new
  generation does not declare a workspace, its windows go to the first one.
- With several monitors, each display chooses its own workspace: set the content of each display's viewport to the
  workspace you want. See [Monitors in plugins](/guides/monitors-in-plugins#mirror-or-span-monitors).

## Next: window management

[Window management](/guides/window-management) sets how windows take the focus, raise and react to titlebar clicks.
