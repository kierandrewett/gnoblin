# Workspaces

The bundled `workspace-switcher` [plugin](/plugins#bundled-plugins) makes the workspaces that its block of
[config.kdl](/guides/configuration-files) declares, in the order it declares them. There are no default workspaces.

With no `workspace` in the block, or with the plugin off, there is no workspace: none is listed to a panel or to
`gnoblinctl workspace list`, and `Super+1` to `Super+9` switch nothing. Windows still open and are placed as usual.

## Declare the workspaces

This declares three workspaces and tiles the windows of the second:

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
    }
}
```

![The Code workspace after Super+2: three terminals tiled as a master on the left and a stack of two on the right, 12 pixels apart](../images/gnoblin-workspace-master-stack.png)

The overview, opened with a tap of Super, shows them in the order the block declares them:

![The overview with three cards, Web with Firefox, Code with the three terminals and Chat with Text Editor](../images/gnoblin-workspace-overview.png)

### Workspace settings

The id comes after `workspace`. Every other setting is optional:

| Setting     | Accepted values                                                                     | Default    | Effect                                                      |
| ----------- | ----------------------------------------------------------------------------------- | ---------- | ----------------------------------------------------------- |
| id          | 1 to 64 letters, digits, dots, underscores or dashes; starts with a letter or digit | (required) | The name that rules, scripts and `gnoblinctl` use           |
| `name`      | Text of 1 to 80 characters                                                          | the id     | The name panels and the overview show                       |
| `layout`    | `floating`, `strip`, `master-stack`, `grid`, `monocle` or `dwindle`                 | `floating` | How the workspace arranges its windows                      |
| `inner-gap` | A number of pixels, `0` to `1000`                                                   | `0`        | The space between tiled windows                             |
| `outer-gap` | A number of pixels, `0` to `1000`                                                   | `0`        | The space between tiled windows and the screen edge         |
| `output`    | A monitor's connector name                                                          | none       | The monitor that shows the workspace when the plugin starts |

Write a workspace with no settings on one line, `workspace "chat"`, and one with settings as a block,
`workspace "web" { name "Web" }`.

### Layouts

| Value          | Effect                                                                                      |
| -------------- | ------------------------------------------------------------------------------------------- |
| `floating`     | Windows stay where they open or where you put them                                          |
| `strip`        | One column per window in a horizontal strip that scrolls to keep the focused window in view |
| `master-stack` | The first window takes the master area and the others share a stack beside it               |
| `grid`         | Every window the same size, in rows and columns                                             |
| `monocle`      | The focused window fills the area and the others are hidden                                 |
| `dwindle`      | A new window splits the cell of the focused window in two                                   |

- The gaps apply to the tiling layouts. `floating` leaves windows where they are, and `strip` puts its columns edge to
  edge.
- Drag the divider between the master area and the stack to change its share.
- A tiling layout tells each window it places that it is tiled, so a terminal fills its tile instead of rounding its
  size down to whole character cells.

### When a change applies

Saving the file applies the block at once:

- A workspace new to the block is made, and each one it declares takes the name, layout and gaps the block gives it.
- A workspace you remove from the block stays, with its windows. No key reaches it any more by position.
- A mistake is logged with its file and line. A wrong value keeps that setting's default, a `workspace` with no valid
  id is left out, and an id written twice keeps the first one.

The lines of one file keep their order. The bare `workspace` lines of a later file, or of the lines after an
`include`, replace the bare lines written before them. A block merges with the block of the same id in any file: see
[How plugin sections merge](/guides/configuration-files#how-plugin-sections-merge).

When the plugin starts, a workspace that already has one of the ids is used as it is. Another plugin may have made it,
or the session kept it while the plugin was off.

## Switch workspaces

| Input                                   | What it does                                                                                   |
| --------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `Super+1` to `Super+9`                  | Shows the workspace at that position, in the order the block declares them                     |
| A three-finger swipe                    | Slides to the next or the previous workspace                                                   |
| `Super+Ctrl` and a left drag            | Turns the workspaces as a [cube](#turn-the-workspaces-as-a-cube), when the `cube` plugin is on |
| The window menu's **Move to workspace** | Moves the window to another workspace                                                          |

The `workspace-switcher` plugin binds the keys, and the `workspace-slide` plugin the swipe. Turn either off with
`workspace-switcher false` or `workspace-slide false` in `config.kdl`.

A key past the last declared workspace does nothing, so with three workspaces `Super+4` to `Super+9` are free for
[shortcuts](/guides/shortcuts) of your own.

Switching slides the new workspace in over a quarter of a second. The other workspace's windows are then hidden
completely: nothing of them is drawn, and they take no pointer input until you come back.

The keyboard goes with you, to the window you used last on the workspace you switch to, or to no window when that
workspace is empty. A window kept on every workspace (a `sticky` [window rule](/guides/window-rules)) that had the
keyboard keeps it.

### Workspace keys

The `workspace-switcher` plugin also exports functions that a [shortcut](/guides/shortcuts) binds to a key with `call`.
This binds keys to step through the workspaces and to move windows between them:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    previous binding="Super+Control+Left" call="workspace-switcher::previous"
    next binding="Super+Control+Right" call="workspace-switcher::next"
    move-1 binding="Super+Shift+1" call="workspace-switcher::move-to 1"
    move-2 binding="Super+Shift+2" call="workspace-switcher::move-to 2"
    // Take the window along to the next or previous workspace.
    take-next binding="Super+Control+Shift+Right" call="workspace-switcher::move-next follow"
    take-previous binding="Super+Control+Shift+Left" call="workspace-switcher::move-previous follow"
}
```

| Function                            | Arguments           | What it does                                                                    |
| ----------------------------------- | ------------------- | ------------------------------------------------------------------------------- |
| `workspace-switcher::next`          | none                | Shows the declared workspace after the one on the monitor under the pointer     |
| `workspace-switcher::previous`      | none                | Shows the declared workspace before it                                          |
| `workspace-switcher::go-to`         | a position `N`      | Shows the workspace at position `N`, as `Super+N` does                          |
| `workspace-switcher::move-to`       | `N`, then `follow`  | Moves the window that has the keyboard to the workspace at position `N`         |
| `workspace-switcher::move-next`     | `follow` (optional) | Moves that window to the declared workspace after the one it is on              |
| `workspace-switcher::move-previous` | `follow` (optional) | Moves that window to the declared workspace before the one it is on             |
| `workspace-switcher::focus-left`    | none                | Gives the keyboard to the column left of the focused one on a `strip` workspace |
| `workspace-switcher::focus-right`   | none                | Gives the keyboard to the column right of it                                    |

- Positions count from 1 in the order the block declares the workspaces.
- With `follow`, the window moves, its workspace is shown, and the window keeps the keyboard. Without it you stay
  where you are. `follow` is optional for `move-to` too.
- Nothing wraps round: past the last or the first workspace, the function does nothing.
- On a workspace whose layout is not `strip`, `focus-left` and `focus-right` do nothing.
- Each answers what it did, which `gnoblinctl plugin call workspace-switcher::next` prints.

## Turn the workspaces as a cube

The bundled `cube` plugin shows the workspaces as the faces of a cube. It is off until `config.kdl` has a `cube` block:

```kdl
// ~/.config/gnoblin/config.kdl
cube {
    fov 50
    duration 300
    depth 0.4
}
```

Hold `Super+Ctrl` and drag with the left button on a monitor. Each declared workspace is one face, in the order the
block declares them, and each face shows that workspace's windows as they are:

![The cube half-way between the Web and Code workspaces, Firefox on one face and the terminals on the next](../images/gnoblin-workspace-cube.png)

| Setting    | Accepted values             | Default | Effect                                               |
| ---------- | --------------------------- | ------- | ---------------------------------------------------- |
| `fov`      | Degrees, `10` to `150`      | `50`    | The view's vertical angle                            |
| `duration` | Milliseconds, `0` to `5000` | `300`   | How long the cube settles on a face after you let go |
| `depth`    | Monitor widths, `0` to `4`  | `0.4`   | How far the cube moves away while it turns           |

Saving the block applies it at once. A key it leaves out, or one with a mistake, keeps its default.

- Dragging across the monitor's width turns one face. Dragging right brings the workspace before into view, and left
  the one after, round the end of the list.
- Let go, and the cube settles on the nearest face and shows that workspace. A new drag during the settle takes the cube
  where it is drawn and turns it from there. With
  [reduced motion](/guides/appearance#light-and-dark) it settles at once.
- A face shows each window as the monitor does, with its titlebar, rounded corners, shadow and border. The software
  renderer draws them without the shadow, the border and the rounded corners.
- With one workspace the drag does nothing.
- Turn it off with `cube false`, or remove its block.

## Several monitors

`Super+1` to `Super+9` act on the monitor under the pointer. When the workspace you ask for is already shown on another
monitor, it stays there and the keyboard moves to that monitor. Nothing swaps, so each monitor keeps what it shows.

The keyboard moves because the bundled `window-state` plugin runs the focus policy. Without it, the keyboard stays
where it is.

`output` puts a workspace on a monitor when the plugin starts. Name the monitor as `gnoblinctl output list` shows it:

```kdl
// ~/.config/gnoblin/config.kdl
workspace-switcher {
    workspace "web"
    workspace "chat" {
        output "DP-2"
    }
}
```

A monitor that is not connected when the plugin starts is logged, and the workspace is shown where it would be with no
`output`.

## Workspaces in a plugin

A [plugin](/write-a-plugin) declares its own workspaces in code, each with a layout. This adds a workspace `dev` that
tiles its windows as a master and a stack, 12 pixels apart and 8 pixels from the screen edge:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{Gaps, MasterStackLayout, MasterStackLayoutOptions, Workspace, WorkspaceOptions, Workspaces};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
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
    Workspaces::get(&objects)?.add(&dev)?;
    Ok(())
}
```

| Argument or option | Accepted values                              | Default     | Effect                                            |
| ------------------ | -------------------------------------------- | ----------- | ------------------------------------------------- |
| id                 | A unique, non-empty string                   | (required)  | The identity that code and keys refer to          |
| `name`             | A string                                     | the id      | The name shown for the workspace                  |
| `layout`           | A layout object                              | floating    | How the windows of the workspace are arranged     |
| `gaps`             | `inner` and `outer`, logical pixels from `0` | `0` and `0` | The space between windows, and at the screen edge |

A layout's own `gap` replaces the workspace's inner gap. Adding a workspace whose id is already in the list is refused.
The first workspace you add is shown when the plugin starts. With `workspace-switcher false` in `config.kdl`, the
workspaces your plugin adds are the only ones.

Until a plugin adds a workspace, the library keeps one unlisted workspace, so a window has somewhere to go. A panel,
`gnoblinctl` and the seat's workspace properties do not show it, and the first workspace a plugin adds takes its
windows.

### Layout classes

Each built-in layout is a class, with options that its reference page lists:

| Class                                                     | Arranges windows                                                    |
| --------------------------------------------------------- | ------------------------------------------------------------------- |
| [`FloatingLayout`](/reference/std/floating-layout)        | Where they open or where you put them                               |
| [`MasterStackLayout`](/reference/std/master-stack-layout) | In a master area and a stack, with a `ratio` for the master's share |
| [`GridLayout`](/reference/std/grid-layout)                | The same size, in rows and columns                                  |
| [`MonocleLayout`](/reference/std/monocle-layout)          | One at a time, filling the area                                     |
| [`DwindleLayout`](/reference/std/dwindle-layout)          | Each in a cell split from the focused window's                      |
| [`StripLayout`](/reference/std/strip-layout)              | In a horizontal strip of columns                                    |
| [`ArcLayout`](/reference/std/arc-layout)                  | Around the viewer on an arc, the focused one in front               |
| [`CarouselLayout`](/reference/std/carousel-layout)        | As cards on a perspective ring, the focused one in front            |

The [Workspace](/reference/std/workspace) and [Workspaces](/reference/std/workspaces) pages list every member, and
[Layout](/reference/std/types/workspace#layout) is the interface a plugin implements for a layout of its own.

### Switch and move

- `workspace.show()` shows a workspace.
- `client.move_to_workspace(&workspace)` moves a window and answers whether it moved. It does not move a fullscreen
  window or a dialog, so check the answer when the window must end up on the workspace.
- `workspaces.by_id(id)` looks a workspace up, and answers nothing for an id you did not add.

The [Named workspaces](/recipes/named-workspaces) recipe binds `Super+1` to `Super+4` to show four workspaces and sends
editor windows to one. To place windows when they open, see the `workspace` setting in
[Window rules](/guides/window-rules#settings).

### What the library does for you

- Removing a workspace moves its windows to the workspace before it (the one after, for the first) and shows that one
  where the removed one was shown. The last workspace is refused, and `remove` answers `false`.
- `workspace.walk(step)` moves the focus along the workspace's windows.
- Maximised and snapped windows are refitted when the work area changes, as when a bar appears with the
  [safe-areas](/guides/safe-areas) plugin on. That plugin also moves floating windows back inside.
- A reload keeps the desktop where you left it: which window is on which workspace, which workspace each monitor shows,
  where you left a floating window, its snap, and the size a maximised or fullscreen window returns to.
- A reload matches workspaces by id. A window stays on the workspace with its id and is not placed again. When the new
  generation does not declare a workspace, its windows go to the first one.
- A floating window that an app hides and shows again goes back where you left it, at the size the app gives it. A
  dialog is centred on its parent again instead, and a window whose place is on no monitor is placed like a new one.
- With several monitors, each display chooses its own workspace: set the content of each display's viewport to the
  workspace you want. See [Monitors](/guides/monitors#mirror-or-span-monitors).

While a plugin runs the focus policy, as the bundled `window-state` plugin does, the library also moves the keyboard:

- A focused window that closes hands the keyboard to its neighbour in the workspace, the next or else the previous. A
  dialog hands it to its parent, and the strip to the next column or else the previous one. A layout with an
  `on_client_removed` of its own decides for itself.
- Showing a workspace that another monitor already shows gives that monitor's topmost window the keyboard.
- A focused window moved to a workspace on no monitor, or on another monitor, hands the keyboard to the first window
  left on its old workspace.
- When the last monitor goes, the window on it that had the keyboard loses it.
- A monitor that comes back to a workspace that waited hidden gives its first window the keyboard when no window has
  it.

With no plugin running the focus policy, none of these move the keyboard.

## Next: window management

[Window management](/guides/window-management) sets how windows take the focus, raise and react to titlebar clicks.
