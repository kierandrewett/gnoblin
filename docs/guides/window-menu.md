# Window menu

Two small dialogs belong to a window: the window menu, and the alert for a window that has stopped answering. The bundled
`window-menu` plugin draws the menu, and the `alerts` plugin draws the alert.

Gnoblin itself draws neither: each plugin renders its picture with a UI library and hands the pixels to the compositor, so a
[plugin of your own](/write-a-plugin) can draw them instead.

To turn either off, write `window-menu false` or `alerts false` in `config.kdl`; see [Plugins](/plugins#turn-a-plugin-off).

## Open the menu

The menu opens when:

- You right-click a titlebar. That runs `action-right-click-titlebar` of the
  [window-state block](/guides/window-management#titlebar-clicks), which is `menu` by default.
- A client calls `xdg_toplevel.show_window_menu` with a serial the compositor gave it on an input event. A request with any
  other serial is ignored, because a menu takes the keyboard and a client could otherwise steal it.
- You press `Alt+space`, which the `window-menu` plugin binds for the focused window
  ([keys the bundled plugins bind](/guides/shortcuts#keys-the-bundled-plugins-bind)). With the plugin off the key is free.
- A program calls `window.request_menu`.

When plugins manage the window, the compositor sends each of these to them as a `menu` request on the window, with the
anchor in global logical coordinates. No `menu_requested` signal goes out then, so a second program does not open a second
menu over the plugin's.

Otherwise, a program hears the request as the `gnoblin.window.menu_requested` signal. It carries:

- The anchor rectangle: `x`, `y`, `width` and `height`.
- The `source`: `client` when an app asked for the menu, or `extension` when a program called `window.request_menu`.
- The `seat`.

The menu offers:

| Entry             | What it does                                                                                                                                               |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Maximise, Restore | Maximises the window. Restore leaves maximise or fullscreen.                                                                                               |
| Minimise          | Minimises the window.                                                                                                                                      |
| Move, Resize      | Starts the keyboard mode. Off for a maximised or tiled window.                                                                                             |
| Always on top     | Keeps the window over the others of its workspace. A fullscreen window there covers it until it leaves fullscreen. Wins over a window rule's `keep-above`. |
| Move to workspace | Opens a submenu with a workspace on each line.                                                                                                             |
| Close             | Asks the window to close.                                                                                                                                  |

An entry that does not apply is dim and the keyboard skips it.

### Keys and pointer

- Up and Down move the selection, and wrap round at the ends.
- A menu opened with `Alt+space` has its first entry selected, so Return runs it. A menu opened with the pointer or by a
  client has none selected until a key or the pointer selects one.
- Return, keypad Enter or Space runs the selected entry. Right opens a submenu, and Left closes it. Escape closes the
  submenu, or the menu when none is open.
- The pointer selects the entry it is over, and a left click runs it. An entry with a submenu opens it when the pointer
  comes onto it. A submenu closed with Escape or Left stays closed until the pointer goes to another entry. A press anywhere
  else closes the menu and is not passed on.

Only one menu is open at a time, and asking for another closes the first. The menu also closes when its window closes, when the
session locks and when the not-responding alert opens. None opens while the session is locked.

The menu for a `secure` window is `secure`, so a screen capture masks it. The menu takes the keyboard while it is open and gives
it back on close.

### Move and Resize

Move and Resize use the keyboard, as do `Alt+F7` (move) and `Alt+F8` (resize) on the focused window:

- The arrow keys move the window by 16 pixels, or grow and shrink it for Resize, never below 120 by 80.
- Return, Enter or Space keeps the new place, and Escape puts the window back.
- With the [safe-areas](/guides/safe-areas) plugin, the window stays inside the work area. The mode ends when the window
  closes or the session locks.
- It does not start for a window that is fullscreen, maximised, tiled or not showing. A snapped window is unsnapped first.

The `window-menu` plugin starts the keyboard modes with the menu. A plugin of your own starts the library's
`Repositioning` service, then starts a mode on a window with `move_with_keys()` or `resize_with_keys()`. This `src/lib.rs`
of a [plugin](/write-a-plugin) moves the focused window with the arrow keys when you press `Super+F7`:

```rust
use gnoblin::Gnoblin;
use gnoblin::stdlib::Repositioning;
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // The keyboard modes need the service running.
    Repositioning::get(&g.objects()?.std()?)?.start()?;
    g.bind("Super+F7", |g| -> gnoblin::Result<()> {
        if let Some(client) = g.input()?.focused_client()? {
            // False for a window the mode does not take, such as a maximised one.
            client.move_with_keys()?;
        }
        Ok(())
    })?;
    Ok(())
}
```

## Draw your own menu

Turn the bundled plugin off with `window-menu false`, then answer the `menu` request in a plugin of your own: add a
`RequestListener` to `WindowState` and `take()` the `menu` request. Taking it stops anything else from answering.

The request carries the window and the anchor in global logical coordinates. Use the window's own id for what the menu
does, because focus may have moved while the menu was open.

Render the menu with any UI library and show it as `buffer` nodes in the compositor's tree, as `plugins/window-menu` does
with iced. A menu you draw yourself should take the keyboard, close on a press elsewhere, and be `secure` when the window
is, as the bundled menu does. Start the keyboard Move and Resize with `Repositioning`, shown above.

The source tree has a working request listener in `examples/32-native-policy`. The reference has every member:
[WindowState](/reference/std/window-state) and [RequestListener](/reference/std/types/policy#request_listener).

## The not-responding alert

The compositor pings each client that has a window. A client that leaves a ping unanswered for longer than
`check-alive-timeout` of the [window-management section](/guides/window-management#unresponsive-windows) (5000 ms by
default; 0 turns the pings off) has its windows marked `unresponsive`. The `alerts` plugin looks at the windows once a
second and opens an alert for each one that has stopped answering:

- **Wait** closes the alert. It does not come back for that window until the window has answered a ping and then stopped
  answering again. It is the default, and Escape chooses it.
- **Force quit** kills the window's process. It does nothing for the first half second, so a click or key already on its way
  cannot press it. The compositor refuses its own process, init, and a process that is not the one that opened the window.

The alert takes the keyboard and gives it back when it closes. It is `secure` when the window is, closes by itself when the window
answers again or goes, and does not open while the session is locked.

To draw your own alert, turn the `alerts` plugin off with `alerts false`, and read the window's `unresponsive` property in
a plugin of your own. The client's `kill()` method is the call behind Force quit. The bundled plugin is in
`plugins/alerts`.

## Next: X11 apps

[X11 apps](/guides/x11-apps) sets what apps that need an X server may do.
