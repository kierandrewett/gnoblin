# Shortcuts

Bind a key in your shell file and it starts a program or runs a function of yours. Pointer drags and touchpad gestures use
the same call.

- TypeScript: `gnoblin.input.primary.bind(trigger, function)`.
- Python: `@gnoblin.bind(trigger)` on a function.
- Rust: `g.bind(trigger, closure)` in your shell's `main`.

Put the code in your [shell file](/guides/configuration-files). Saving the file reloads a running TypeScript or Python shell.

## Launch a command

This opens a terminal with Super+Enter and a launcher with Super+D:

::: tabs

```typescript
const input = gnoblin.input.primary;

input.bind("Super+Return", () => {
    gnoblin.spawn(["foot"]);
});
input.bind("Super+d", () => {
    gnoblin.spawn(["fuzzel"]);
});
```

```python
from gnoblin import gnoblin


@gnoblin.bind("Super+Return")
def terminal():
    gnoblin.spawn(["foot"])


@gnoblin.bind("Super+d")
def launcher():
    gnoblin.spawn(["fuzzel"])
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let shell = g.clone();
    g.bind("Super+Return", move || shell.spawn(&["foot".to_owned()], None))?;
    let shell = g.clone();
    g.bind("Super+d", move || shell.spawn(&["fuzzel".to_owned()], None))?;
    Ok(())
}
```

:::

Replace `foot` and `fuzzel` with installed programs. `spawn` takes the program and then each argument as a separate
string in one list, so a space inside a string stays in that argument. In Rust, `spawn` takes the program and
`spawn_with` passes arguments.

![Fuzzel searching for Firefox on a clean Waybar desktop, with the pointer visible](../images/gnoblin-waybar-launcher.png)

## Run a function

A key is a function, so it can do more than start a program:

::: tabs

```typescript
const input = gnoblin.input.primary;

input.bind("Super+q", () => {
    input.focusedClient?.close();
});
input.bind("Super+m", () => {
    gnoblin.spawn(["notify-send", "Gnoblin", "hello"]);
});
```

```python
from gnoblin import gnoblin


@gnoblin.bind("Super+q")
def close_focused():
    focused = next((w for w in gnoblin.windows if w.focused), None)
    if focused:
        focused.close()


@gnoblin.bind("Super+m")
def greet():
    gnoblin.spawn(["notify-send", "Gnoblin", "hello"])
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let shell = g.clone();
    g.bind("Super+q", move || -> gnoblin_std::Result<()> {
        if let Some(client) = shell.clients()?.focused()? {
            client.close()?;
        }
        Ok(())
    })?;
    let shell = g.clone();
    g.bind("Super+m", move || shell.spawn(&["notify-send".to_owned(), "Gnoblin".to_owned(), "hello".to_owned()], None))?;
    Ok(())
}
```

:::

`input.focusedClient` is the window with the keyboard focus, or `null`. In Python it is the window whose `focused` is
true, and in Rust it is `focused()` on the clients collection. A function runs when the key goes down. There is no release
trigger.

### Minimise and restore

`client.maximised`, `client.minimised` and `client.fullscreen` are writable, and writing one asks the compositor for the
change. This binds Super+Down to restore a maximised window first and minimise it on the second press:

::: tabs

```typescript
gnoblin.input.primary.bind("Super+Down", () => {
    const client = gnoblin.input.primary.focusedClient;
    if (!client) {
        return;
    }
    if (client.maximised) {
        client.maximised = false;
    } else {
        client.minimised = true;
    }
});
```

```python
from gnoblin import gnoblin

seat = gnoblin.input.primary


def toggle_window(event):
    client = seat.focused_client
    if client is None:
        return
    if client.maximised:
        client.maximised = False
    else:
        client.minimised = True


seat.bind("Super+Down", toggle_window)
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    g.bind("Super+Down", move || -> gnoblin::Res<()> {
        let input = model.input()?;
        let primary = input.primary()?;
        let Some(client) = primary.focused_client()? else { return Ok(()) };
        if client.maximised()? {
            client.set_maximised(false)?;
        } else {
            client.set_minimised(true)?;
        }
        Ok(())
    })?;
    Ok(())
}
```

:::

A minimised window is hidden and the keyboard goes to the topmost window left. Bring it back from your panel, or with a key
that sets `client.minimised = false` on a window you pick.

## Trigger syntax

A trigger is modifiers and one key, joined by `+`: `Super+Return`, `Alt+Shift+Tab`, `XF86AudioMute`.

| Trigger                  | Keys                                       |
| ------------------------ | ------------------------------------------ |
| `"Super+Return"`         | Super + Enter                              |
| `"Super+Shift+q"`        | Super + Shift + Q                          |
| `"Alt+F8"`               | Alt + F8                                   |
| `"XF86AudioMute"`        | The mute key, with no modifier             |
| `"Super"`                | A tap of Super, with no other key          |
| `"Super+MouseLeft+Drag"` | A drag with Super held and the left button |
| `"WheelUp"`              | The scroll wheel up                        |
| `"Swipe3"`               | A three-finger swipe                       |

- The modifiers are `Shift`, `Ctrl`, `Alt`, `Meta`, `Super` and `Hyper`. Super is usually the Windows-logo key. Names are
  not case-sensitive, so `"super+1"` and `"Super+1"` are one trigger.
- The key is an XKB keysym name, such as `Return`, `F9`, `q` or `XF86AudioMute`. A single letter names the key, so write
  `Super+q`. A literal plus is `plus`.
- A key never depends on the layout, so `Super+1` and `Super+Shift+1` are two triggers, and `Super+!` is refused. Write
  `Super+Shift+1` or `Super+exclam`.
- A pointer trigger is a button, `MouseLeft`, `MouseMiddle` or `MouseRight`, and `Click` or `Drag`. A gesture is `Swipe`
  or `Pinch` and 2 to 5 fingers, with an optional direction such as `Swipe3Left` or `Pinch4In`.
- A trigger with the wrong shape fails the load, and the message names the part that is wrong. The
  [triggers](/reference/core/triggers) page has the whole grammar.

## Media keys

The stock file binds the volume and microphone mute keys through WirePlumber's `wpctl`, and playback through `playerctl`.
Install those commands if you use the matching keys. Brightness keys are not bound. Bind them to a command such as
`brightnessctl` if your hardware and permissions support it:

::: tabs

```typescript
const input = gnoblin.input.primary;

input.bind("XF86MonBrightnessUp", () => {
    gnoblin.spawn(["brightnessctl", "set", "5%+"]);
});
input.bind("XF86MonBrightnessDown", () => {
    gnoblin.spawn(["brightnessctl", "set", "5%-"]);
});
```

```python
from gnoblin import gnoblin


@gnoblin.bind("XF86MonBrightnessUp")
def brighter():
    gnoblin.spawn(["brightnessctl", "set", "5%+"])


@gnoblin.bind("XF86MonBrightnessDown")
def dimmer():
    gnoblin.spawn(["brightnessctl", "set", "5%-"])
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let shell = g.clone();
    g.bind("XF86MonBrightnessUp", move || shell.spawn(&["brightnessctl".to_owned(), "set".to_owned(), "5%+".to_owned()], None))?;
    let shell = g.clone();
    g.bind("XF86MonBrightnessDown", move || shell.spawn(&["brightnessctl".to_owned(), "set".to_owned(), "5%-".to_owned()], None))?;
    Ok(())
}
```

:::

## Change or remove a stock key

A trigger is bound once, and binding a bound trigger is refused: the load reports it. Your shell file replaces the stock file as a
whole, and the stock keys are lines of the starter that `gnoblinctl config init` writes.

To change one, edit that line in your copy. For a smaller volume step, change `5%+` to `2%+` on the `XF86AudioRaiseVolume`
line. To drop a stock key, delete its line.

## Commands and shell syntax

A command runs directly. `$HOME`, `~`, pipes and redirection are not expanded. Use an absolute path, a program on `PATH`,
or run a shell yourself:

::: tabs

```typescript
gnoblin.input.primary.bind("Super+Shift+t", () => {
    gnoblin.spawn(["sh", "-c", 'date >> "$HOME/shortcut.log"']);
});
```

```python
from gnoblin import gnoblin


@gnoblin.bind("Super+Shift+t")
def log_time():
    gnoblin.spawn(["sh", "-c", 'date >> "$HOME/shortcut.log"'])
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let shell = g.clone();
    g.bind("Super+Shift+t", move || shell.spawn(&["sh".to_owned(), "-c".to_owned(), "date >> \"$HOME/shortcut.log\"".to_owned()], None))?;
    Ok(())
}
```

:::

This appends the time to `~/shortcut.log` when you press Super+Shift+T.

## Move, resize and snap windows

Super with the left button drags a window, and Super with the right button resizes it from the corner nearest the press.
The stock shell installs both. To use other buttons or modifiers, give the binding a `trigger` and install it:

::: tabs

```typescript
import { FloatingLayout, MoveBinding, ResizeBinding, Workspace, Workspaces } from "gnoblin/std";

Workspaces.get().add(new Workspace("main", { layout: new FloatingLayout() }));
new MoveBinding({ trigger: "Alt+MouseLeft+Drag" }).install();
new ResizeBinding({ trigger: "Alt+MouseRight+Drag" }).install();
```

```python
from gnoblin.std import FloatingLayout, MoveBinding, ResizeBinding, Workspace, Workspaces

Workspaces.get().add(Workspace("main", layout=FloatingLayout()))
MoveBinding(trigger="Alt+MouseLeft+Drag").install()
ResizeBinding(trigger="Alt+MouseRight+Drag").install()
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::Gnoblin;
use gnoblin_std::{
    FloatingLayout, MoveBinding, MoveBindingOptions, ResizeBinding, ResizeBindingOptions, Workspace, WorkspaceOptions,
    Workspaces,
};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let objects = g.objects()?.std()?;
    let layout = FloatingLayout::new(&objects)?.as_layout()?;
    let workspace = Workspace::new_with(&objects, "main", WorkspaceOptions { name: None, gaps: None, layout: Some(layout) })?;
    Workspaces::get(&objects)?.add(&workspace)?;
    MoveBinding::new_with(
        &objects,
        MoveBindingOptions { priority: None, trigger: Some("Alt+MouseLeft+Drag".into()), snap: None, snap_margin: None },
    )?
    .install(None)?;
    ResizeBinding::new_with(
        &objects,
        ResizeBindingOptions { priority: None, trigger: Some("Alt+MouseRight+Drag".into()), grip: None },
    )?
    .install(None)?;
    Ok(())
}
```

:::

Dropping a dragged window on a screen edge tiles it. Release within 4 pixels of an edge:

| Drop on        | Result                         |
| -------------- | ------------------------------ |
| The left edge  | The left half of the work area |
| The right edge | The right half                 |
| The top edge   | The whole work area            |

Left and right win over top at a corner. Drag a snapped window away to restore its size. The work area leaves room for
panels that reserve space, minimum sizes still apply, and fullscreen and fixed-size windows are not snapped.

`MoveBinding` takes two options:

- `snap`: `true` (the default) tiles on a drop at an edge, and `false` turns edge tiling off for that binding.
- `snap_margin`: the distance from the edge in pixels. The default is 4.

`ResizeBinding` takes `grip`, which picks what a press holds:

- `quadrant` (the default): the corner of the quarter of the window you pressed in.
- `nearest`: the nearest edge.
- `top_left`, `top_right`, `bottom_left` or `bottom_right`: always that corner.

Both classes are in the reference: [MoveBinding](/reference/std/move-binding) and [ResizeBinding](/reference/std/resize-binding).

With Bingux installed, Super+Z opens its layout picker. Bingux saves layouts in `~/.config/bingux/snapping.ini`.

For three- and four-finger swipes and pinches, see [Input devices](/guides/input-devices#touchpad-gestures).
