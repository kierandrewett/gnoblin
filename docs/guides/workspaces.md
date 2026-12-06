# Workspaces

The bundled `workspace-switcher` [plugin](/plugins#bundled-plugins) makes the workspaces that the `workspaces` section of
[config.kdl](/guides/configuration-files) declares, in the order it declares them. With no `workspaces` section it makes
four, `1` to `4`.

## Declare the workspaces

```kdl
// ~/.config/gnoblin/config.kdl
workspaces {
    workspace "web" {
        name "Web"
    }
    workspace "code" {
        name "Code"
    }
    workspace "chat" {
        name "Chat"
    }
}
```

Each `workspace` node is one workspace:

| Setting | Accepted values                                          | Default |
| ------- | -------------------------------------------------------- | ------- |
| id      | The key after `workspace`: a non-empty string (required) | none    |
| `name`  | The name shown for it: 1 to 80 characters (required)     | none    |

- The id is what rules, scripts and `gnoblinctl workspace list` use to name the workspace. Writing one id twice is an
  error that `gnoblinctl config validate` names.
- A `workspaces` section with no `workspace` in it is an error: leave the section out to get the four stock workspaces.
- The section is read when the session starts. Log out and back in after a change.
- Each workspace `workspace-switcher` makes is floating: windows stay where they are put.

## Switch workspaces

| Input                                   | What it does                                                                  |
| --------------------------------------- | ----------------------------------------------------------------------------- |
| `Super+1` to `Super+9`                  | Shows the workspace at that position, in the order `config.kdl` declares them |
| A three-finger swipe                    | Slides to the next or the previous workspace                                  |
| The window menu's **Move to workspace** | Moves the window to another workspace                                         |

The `workspace-switcher` plugin binds the keys and the `workspace-slide` plugin the swipe. Turn either off with
`workspace-switcher false` or `workspace-slide false` in `config.kdl`.

A key past the last workspace does nothing, so with three workspaces `Super+4` to `Super+9` are free for
[shortcuts](/guides/shortcuts) of your own.

Switching shows the new workspace with a slide of a quarter of a second, and hides the other workspace's windows completely:
nothing of them is drawn and they take no pointer input until you come back.

## Several monitors

`Super+1` to `Super+9` act on the monitor under the pointer. When the workspace you ask for is already shown on another
monitor, it stays there and the keyboard moves to that monitor. Nothing swaps, so each monitor keeps what it shows. The
keyboard moves because the bundled `window-state` plugin runs the focus policy; without it, the keyboard stays where it is.

## Workspaces in a plugin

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
- Maximised, snapped and floating windows are refitted when a bar changes the work area.
- A reload keeps the desktop where you left it: which window is on which workspace, which workspace each monitor shows,
  where you left a floating window, its snap, and the rectangles that a maximised or fullscreen window returns to.
- A reload matches workspaces by id. A window stays on the workspace with its id and is not placed again. When the new
  generation does not declare a workspace, its windows go to the first one.
- With several monitors, each display chooses its own workspace: set the content of each display's viewport to the
  workspace you want. See [Monitors](/guides/monitors#mirror-or-span-monitors).

## Next: window management

[Window management](/guides/window-management) sets how windows take the focus, raise and react to titlebar clicks.
