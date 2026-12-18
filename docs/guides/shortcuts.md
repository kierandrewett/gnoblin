# Shortcuts

The bundled `shortcuts` plugin binds a key chord to a command, or to a function a plugin exports. Its block in
[config.kdl](/guides/configuration-files) has one entry per shortcut: a name of your choosing, the chord, and the command
or the call. Write the settings of an entry on its line, as properties:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    terminal binding="Super+Return" command="foot"
    brighter binding="XF86MonBrightnessUp" command="brightnessctl set 5%+"
    lock binding="Super+Escape" command="swaylock" trigger="release"
    screenshot binding="Print" command="grim" enable=#false
}
```

A `command` property is one string, split into words the way a shell splits them: quotes keep a space inside one word, as
in `command="foot -T 'my terminal'"`, but no shell runs, so `$HOME` and `~` are not expanded.

Or write each setting as a child of the entry. Then each string of `command` is one argument, exactly as written. One
entry can mix the two forms, but a setting written twice is a mistake the log names with its line:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    // Super+Enter opens a terminal.
    terminal {
        binding "Super+Return"
        command "foot"
    }
    // Super+D opens a launcher.
    launcher {
        binding "Super+d"
        command "fuzzel"
    }
    // The brightness keys, which no bundled plugin binds.
    brighter {
        binding "XF86MonBrightnessUp"
        command "brightnessctl" "set" "5%+"
    }
    dimmer {
        binding "XF86MonBrightnessDown"
        command "brightnessctl" "set" "5%-"
    }
    // Runs when the keys are let go, not when they go down.
    lock {
        binding "Super+Escape"
        command "swaylock"
        trigger "release"
    }
    // Kept in the file, but not bound.
    screenshot {
        binding "Print"
        command "grim"
        enable false
    }
}
```

Replace `foot`, `fuzzel` and the other programs with ones you have installed. Saving the file applies the section at once.

![Fuzzel searching for Firefox on a clean Waybar desktop, with the pointer visible](../images/gnoblin-waybar-launcher.png)

## Settings

The name of an entry is 1 to 64 letters, digits, underscores or dashes. It identifies the shortcut in the log.

| Setting   | Accepted values                                                                                 | Default  | Effect                                                             |
| --------- | ----------------------------------------------------------------------------------------------- | -------- | ------------------------------------------------------------------ |
| `binding` | One key chord, as under [Chord syntax](#chord-syntax)                                           | required | The keys that run the entry                                        |
| `command` | The program, then each argument as a separate string                                            | none     | What runs; one of `command` and `call` is required                 |
| `call`    | An export's name, then each argument; see [Call a plugin's function](#call-a-plugin-s-function) | none     | The plugin function that runs                                      |
| `trigger` | `press` or `release`                                                                            | `press`  | `press` runs when the chord goes down, `release` when it is let go |
| `enable`  | `true` or `false`                                                                               | `true`   | `false` keeps the entry in the file, unbound                       |

An entry has exactly one of `command` and `call`. An entry can also be written `shortcut "name" { … }`.

The plugin checks its block when it loads, and logs each entry with a mistake with its file and line, such as an entry
with neither `command` nor `call`, with both, or with an unknown key. That entry is left out, and the others are bound.
`gnoblinctl config validate` does not check the entries: read the log after you save.

`shortcuts false` turns the plugin off, and then no shortcut of the block is bound. The names `enabled` and `path`
belong to the plugin host at the top of the block, so a shortcut cannot have one of them as its name.

## Call a plugin's function

A plugin can export functions by name, such as `osd::show`. A shortcut with `call` runs one when you press its chord:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    volume-osd {
        binding "Super+v"
        call "osd::show" "Volume 40%"
    }
}
```

`call` takes the export's name, then its arguments. Each argument is read as a bare value is: `true` and `false` are
booleans, a number is an integer or a decimal, and anything else is text.

- `gnoblinctl plugin list` shows each plugin's exports on its `exports:` line.
- When two plugins export the same name, the one earlier in [load order](/plugins#load-order) runs it.
- A name no plugin exports does nothing, and the log says so.

[Plugins](/plugins#call-a-plugin-s-functions) shows how to try a call from a terminal first.

### Functions of the bundled plugins

The bundled plugins bind no keys for these; bind the ones you want:

- `window-state::close`, `maximise`, `fullscreen`, `minimise`, `keep-above`, `sticky`, `snap ZONE`, `restore` and
  `centre` act on the window that has the keyboard: see [Window keys](/guides/window-management#window-keys).
- `workspace-switcher::next`, `previous`, `go-to N`, `move-to N`, `move-next`, `move-previous`, `focus-left` and
  `focus-right` switch workspaces and move windows between them: see [Workspace keys](/guides/workspaces#workspace-keys).
- `idle::toggle` holds the session awake, or lets it idle again: see
  [Keep the session awake from a key](/guides/lock-screen#keep-the-session-awake-from-a-key).

A block of window, workspace and idle keys:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    close binding="Super+q" call="window-state::close"
    close-alt binding="Alt+F4" call="window-state::close"
    fullscreen binding="Super+f" call="window-state::fullscreen"
    maximise binding="Super+Up" call="window-state::maximise"
    restore binding="Super+Down" call="window-state::restore"
    snap-left binding="Super+Left" call="window-state::snap left"
    snap-right binding="Super+Right" call="window-state::snap right"
    previous binding="Super+Control+Left" call="workspace-switcher::previous"
    next binding="Super+Control+Right" call="workspace-switcher::next"
    move-1 binding="Super+Shift+1" call="workspace-switcher::move-to 1"
    stay-awake binding="Super+z" call="idle::toggle"
}
```

## Chord syntax

A chord is modifiers and one key, joined by `+`:

| Chord           | Keys                           |
| --------------- | ------------------------------ |
| `Super+Return`  | Super + Enter                  |
| `Super+Shift+q` | Super + Shift + Q              |
| `Alt+F8`        | Alt + F8                       |
| `Control+minus` | Ctrl + the minus key           |
| `XF86AudioMute` | The mute key, with no modifier |

- The key is an XKB keysym name, such as `Return`, `F9`, `q` or `XF86AudioMute`. A letter can be written in either case:
  `Super+Shift+e` and `Super+Shift+E` are the same chord.
- Write Super as `Super`, because `Mod4` and `Logo` are refused with a message. Super is usually the Windows-logo key.
- A key never depends on the layout, so `Super+1` and `Super+Shift+1` are two chords, and `Super+!` is refused. Write
  `Super+Shift+1` or `Super+exclam`. A minus or plus key is `minus` or `plus`.
- The order of the modifiers does not matter, and the `<Super>Return` spelling works too.

These are the modifiers:

| Modifier  | Key                  |
| --------- | -------------------- |
| `Shift`   | Shift                |
| `Control` | Control; `Ctrl` too  |
| `Alt`     | Alt                  |
| `Meta`    | Meta                 |
| `Super`   | The Windows-logo key |
| `Hyper`   | Hyper                |

`gnoblinctl config validate` names the line of a chord that does not parse.

The [XKB keysym list](https://xkbcommon.org/doc/current/keysyms.html) has every key name. To find the name of a key you
press, run `wev` or `xev` and read the `sym` it prints.

## Keys the bundled plugins bind

The [bundled plugins](/plugins#bundled-plugins) bind these. A shortcut cannot use one of their chords: see
[When a shortcut is refused](#when-a-shortcut-is-refused). Turning a plugin off frees its keys.

| Chord                                                           | What it does                                                       | Plugin               |
| --------------------------------------------------------------- | ------------------------------------------------------------------ | -------------------- |
| `Super+1` to `Super+9`                                          | Shows the Nth declared workspace on the monitor under the pointer  | `workspace-switcher` |
| `Super+space`                                                   | Opens the launcher                                                 | `launcher`           |
| `Alt+Tab`, `Alt+Shift+Tab`                                      | Switches windows, last used first                                  | `window-switcher`    |
| `Super`, tapped on its own                                      | Opens and closes the overview                                      | `overview`           |
| `Super+Shift+H`                                                 | Brings back the last-opened minimised window, focused              | `window-state`       |
| `Alt+space`                                                     | Opens the [window menu](/guides/window-menu) of the focused window | `window-menu`        |
| `Alt+F7`, `Alt+F8`                                              | Moves or resizes the focused window with the arrow keys            | `window-menu`        |
| `Super` and a left drag                                         | Moves the window under the pointer                                 | `pointer-drags`      |
| `Super` and a right drag                                        | Resizes it from the nearest corner                                 | `pointer-drags`      |
| `XF86AudioRaiseVolume`, `XF86AudioLowerVolume`, `XF86AudioMute` | Change the volume with `wpctl`                                     | `media-keys`         |
| `XF86AudioMicMute`                                              | Mutes the microphone with `wpctl`                                  | `media-keys`         |
| `XF86AudioPlay`, `XF86AudioNext`, `XF86AudioPrev`               | Control the media player with `playerctl`                          | `media-keys`         |

`Super+1` to `Super+9` reach the workspaces that the `workspace-switcher` block of `config.kdl` declares, in the order it
declares them. With no `workspace-switcher` block there are no workspaces, so these keys do nothing. A key past the last
declared workspace also does nothing. [Workspaces](/guides/workspaces) shows how to declare them.

Two more gestures open the overview: resting the pointer in the top-left corner, and a four-finger pinch in on the
touchpad. [Window switcher and overview](/guides/window-switcher) sets the key, the corner and the pinch.

A tap of `Super` does not take `Super` from your other chords: `Super` with another key or a click is that chord as
before.

Install `wpctl` (WirePlumber) and `playerctl` if you use those keys. Brightness keys are not bound; the example above binds
them to `brightnessctl`.

## When a shortcut is refused

A chord is bound once. An entry whose chord does not parse, or that another entry or a plugin already binds, is not bound,
and the log names it and the reason. The other entries are bound:

```sh
gnoblinctl log --level WARN --since 10m
```

Change or remove the entry the log names, and save again.

## Commands and shell syntax

A command runs directly. `$HOME`, `~`, pipes and redirection are not expanded. Use an absolute path, a program on `PATH`,
or run a shell yourself:

```kdl
shortcuts {
    log-time {
        binding "Super+Shift+t"
        command "sh" "-c" "date >> \"$HOME/shortcut.log\""
    }
}
```

This appends the time to `~/shortcut.log` when you press Super+Shift+T.

## Bind a key in a plugin

A [plugin](/write-a-plugin) binds keys in code, which can do more than start a program.
`g.bind(trigger, closure)` runs the closure when the key goes down:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Super+Q closes the window that has the keyboard
    g.bind("Super+q", |g| -> gnoblin::Result<()> {
        if let Some(client) = g.clients()?.focused()? {
            client.close()?;
        }
        Ok(())
    })?;
    // Super+M runs a program with its arguments
    g.bind("Super+m", |g| g.spawn(["notify-send", "Gnoblin", "hello"]))?;
    Ok(())
}
```

`focused()` on the clients collection is the window with the keyboard focus, if any. `spawn` takes the program and each
argument as a separate string, so a space inside a string stays in that argument.

A plugin's triggers also name pointer buttons, the scroll wheel and touchpad gestures:

| Trigger                  | Input                                                      |
| ------------------------ | ---------------------------------------------------------- |
| `"Super"`                | A tap of Super, with no other key                          |
| `"Super+MouseLeft+Drag"` | A drag with Super held and the left button                 |
| `"Super+WheelDown"`      | Each notch the scroll wheel turns down while Super is held |
| `"Swipe3"`               | A three-finger swipe                                       |

Triggers take these forms, and the [triggers](/reference/core/triggers) page has the whole grammar:

| Trigger form   | Accepted values                                                                  | Runs                                    |
| -------------- | -------------------------------------------------------------------------------- | --------------------------------------- |
| Pointer        | `MouseLeft`, `MouseMiddle` or `MouseRight`, then `Click` or `Drag`               | On the click, or through the drag       |
| Wheel          | `WheelUp`, `WheelDown`, `WheelLeft` or `WheelRight`, with at least one modifier  | Once for each notch                     |
| Swipe or pinch | `Swipe` or `Pinch`, 2 to 5 fingers, optional direction: `Swipe3Left`, `Pinch4In` | As the gesture runs                     |
| Hold           | `Hold` and 2 to 5 fingers: `Hold3`                                               | When the fingers lift, not if they move |

A wheel binding stops the window under the pointer from scrolling for that direction; a notch the other way still scrolls
it.

### Hot corners and screen edges

`bind_region(region, dwell_ms, closure)` runs a closure when the pointer rests in a corner or against an edge of a
monitor:

| Argument   | Accepted values                                                                            | Meaning                                    |
| ---------- | ------------------------------------------------------------------------------------------ | ------------------------------------------ |
| `region`   | `top-left`, `top-right`, `bottom-left`, `bottom-right`, `top`, `bottom`, `left` or `right` | The corner or edge                         |
| `dwell_ms` | `0` to `10000`                                                                             | How long the pointer must rest there first |

This opens a launcher when the pointer stays in the top-left corner for 150 ms:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Rest the pointer in the corner for 150 ms
    g.host().bind_region("top-left", 150, |g, event| {
        if event.pressed() {
            g.spawn("fuzzel").ok();
        }
    })?;
    Ok(())
}
```

The closure hears `Press` when the time is up and `Release` when the pointer leaves. Every monitor has the region, and
the pointer and the window under it behave as usual. Nothing fires while the session is locked.

The pointer has to come into the region. If it is already there when the plugin starts (the pointer starts in the
top-left corner), or stays there while the session is locked or the plugin holds a grab of the pointer, the region fires
only after the pointer leaves and comes back.

### Touchscreen gestures

`bind_touch_gesture(kind, fingers, edge, closure)` runs a closure for each step of a swipe or pinch on a touchscreen:

| Argument  | Accepted values                                                         | Meaning                                                       |
| --------- | ----------------------------------------------------------------------- | ------------------------------------------------------------- |
| `kind`    | `GestureKind::Swipe` or `GestureKind::Pinch`; a touchscreen has no hold | The movement to take                                          |
| `fingers` | `2` to `5`                                                              | How many fingers touch the screen                             |
| `edge`    | `None`, or `Some(ScreenEdge::Left)`, `Right`, `Top` or `Bottom`         | With an edge, only a swipe that starts within 48 pixels of it |

This takes a two-finger swipe in from the left edge:

```rust
use gnoblin::Gnoblin;
use gnoblin::host::{GestureKind, ScreenEdge};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Called for each step of the gesture
    g.host().bind_touch_gesture(GestureKind::Swipe, 2, Some(ScreenEdge::Left), |_, step| {
        println!("{:?} {}", step.phase, step.dx);
    })?;
    Ok(())
}
```

The fingers reach the app under them as usual until the gesture is recognised. From then on the gesture is the plugin's:
the app's touches are cancelled, and it hears nothing more until every finger has lifted.

`dx` and `dy` are in logical pixels from where the gesture began. A swipe or pinch no plugin takes stays with the app,
and nothing is recognised while the session is locked.

### Minimise and restore

`set_maximised`, `set_minimised` and `set_fullscreen` ask the compositor for the change. This binds Super+Down to restore a
maximised window first and minimise it on the second press:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Super+Down: restore a maximised window, otherwise minimise it
    g.bind("Super+Down", |g| -> gnoblin::Result<()> {
        let input = g.input()?;
        let primary = input.primary()?;
        // Nothing to do when no window has the keyboard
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

A minimised window is hidden and the keyboard goes to the topmost window left.

### Move, resize and snap windows

The `pointer-drags` plugin moves a window with Super and the left button, and resizes it with Super and the right button. A
plugin of your own installs the same bindings, and a `trigger` picks other buttons or modifiers:

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{
    FloatingLayout, MoveBinding, MoveBindingOptions, ResizeBinding, ResizeBindingOptions, Workspace, WorkspaceOptions,
    Workspaces,
};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    // Window moving and resizing need a floating workspace
    let layout = FloatingLayout::new(&objects)?.as_layout()?;
    let workspace = Workspace::new_with(&objects, "main", WorkspaceOptions { name: None, gaps: None, layout: Some(layout) })?;
    Workspaces::get(&objects)?.add(&workspace)?;
    // Move with Alt and the left button instead of Super
    MoveBinding::new_with(
        &objects,
        MoveBindingOptions { priority: None, trigger: Some("Alt+MouseLeft+Drag".into()), snap: None, snap_margin: None },
    )?
    .install()?;
    // Resize with Alt and the right button
    ResizeBinding::new_with(
        &objects,
        ResizeBindingOptions { priority: None, trigger: Some("Alt+MouseRight+Drag".into()), grip: None },
    )?
    .install()?;
    Ok(())
}
```

A window dropped at a screen edge snaps to it while `edge-tiling` is on, which is the default; see
[Snap to a screen edge](/guides/window-management#snap-to-a-screen-edge).

| Binding         | Option        | Accepted values                                                               | Default    | Effect                                         |
| --------------- | ------------- | ----------------------------------------------------------------------------- | ---------- | ---------------------------------------------- |
| `MoveBinding`   | `snap`        | `true`, `false`                                                               | `true`     | `false` turns edge tiling off for that binding |
| `MoveBinding`   | `snap_margin` | Pixels from the edge                                                          | `4`        | How close to an edge a drop snaps              |
| `ResizeBinding` | `grip`        | `quadrant`, `nearest`, `top_left`, `top_right`, `bottom_left`, `bottom_right` | `quadrant` | What a press holds                             |

The `grip` values: `quadrant` holds the corner of the quarter of the window you pressed in, `nearest` the nearest edge,
and the four corner names always that corner.

A move drag on a maximised window restores the window to the size it had before, under the pointer, and then moves it. A
resize drag keeps the edges you are not dragging in place, also when the application rounds its size, as a terminal does.

Both classes are in the reference: [MoveBinding](/reference/std/move-binding) and [ResizeBinding](/reference/std/resize-binding).

For touchpad swipes and pinches that run a command, see [Input devices](/guides/input-devices#touchpad-gestures).

## Next: workspaces

[Workspaces](/guides/workspaces) names your workspaces and says how many there are.
