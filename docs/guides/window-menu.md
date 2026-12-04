# Window menu

Two small dialogs belong to a window: the window menu, and the alert for a window that has stopped answering. The bundled
`window-menu` plugin draws the menu, and the `alerts` plugin draws the alert. Both come from the std library, so a
[plugin of your own](/write-a-plugin) can change what they offer or draw its own.

To turn either off, write `window-menu false` or `alerts false` in `config.kdl`; see [Plugins](/plugins#turn-a-plugin-off).

## Open the menu

The menu opens when:

- You right-click a titlebar. That runs `action-right-click-titlebar` of the
  [window-management section](/guides/window-management#titlebar-clicks), which is `menu` by default.
- A client calls `xdg_toplevel.show_window_menu` with a serial the compositor gave it on an input event. A request with any
  other serial is ignored, because a menu takes the keyboard and a client could otherwise steal it.
- You press `Alt+space`, the [window-menu key](/guides/shortcuts#the-window-menu-key).
- A program calls `window.request_menu`.

When plugins manage the window, the compositor sends each of these to them as a `menu` request on the window, with the
anchor in global logical coordinates. No `menu_requested` signal goes out then, so a second program does not open a second
menu over the plugin's.

Otherwise, a program hears the request as the `gnoblin.window.menu_requested` signal. It carries:

- The anchor rectangle: `x`, `y`, `width` and `height`.
- The `source`: `client`, `keyboard` or `extension`.
- The `seat`.

The menu offers:

| Entry             | What it does                                                   |
| ----------------- | -------------------------------------------------------------- |
| Maximise, Restore | Maximises the window. Restore leaves maximise or fullscreen.   |
| Minimise          | Minimises the window.                                          |
| Move, Resize      | Starts the keyboard mode. Off for a maximised or tiled window. |
| Always on top     | Keeps the window over windows that are raised later.           |
| Move to workspace | Opens a submenu with a workspace on each line.                 |
| Close             | Asks the window to close.                                      |

An entry that does not apply is dim and the keyboard skips it.

### Keys and pointer

- Up, Down, Tab and Shift+Tab move the selection, and Home and End go to the ends. A letter jumps to the next entry that
  starts with it.
- Return or Space runs the selected entry. Right opens a submenu, and Left closes it. Escape closes the submenu, or the menu
  when none is open.
- The pointer selects the entry it is over, and a left click runs it. An entry with a submenu opens it as soon as the pointer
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
- The window stays inside the work area. The mode ends when the window closes or the session locks.
- It does not start for a window that is fullscreen, maximised, tiled or not showing. A snapped window is unsnapped first.

The `window-menu` plugin starts the keyboard modes with the menu. A plugin of your own starts the library's modes with
`Repositioning`, or gives the service closures of its own through its `move_with_keys` and `resize_with_keys` members:

```rust
use gnoblin::std::Repositioning;
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    Repositioning::get(&g.objects()?.std()?)?.start()?;
    Ok(())
}
```

## Change what the menu offers

A plugin gives the menu a menu provider. Its `items` method takes a window's id, as text, and returns the list of
entries to show. Each entry is a `MenuEntry`: a label and any of these:

| Field             | Meaning                                                                      |
| ----------------- | ---------------------------------------------------------------------------- |
| `run`             | A function that receives the window's id. It runs after the menu has closed. |
| `enabled`         | `false` shows the entry dim, and the keyboard skips it.                      |
| `checked`         | `true` shows a tick.                                                         |
| `submenu`         | A list of entries. Use it instead of `run`.                                  |
| `submenu_entries` | A closure that takes the window's id and returns the entries of the submenu. |
| `separator`       | `true` draws a rule between groups. An entry with `separator` has no label.  |

```rust
use gnoblin::{ClientQuery, Gnoblin};
use gnoblin::std::{MenuEntry, MenuProviderHandlers, WindowMenus};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let menus = WindowMenus::get(&objects)?;
    let find = |g: &Gnoblin, id: &str| {
        let query = ClientQuery { id: Some(id.to_string()), ..Default::default() };
        g.find_clients_with(&query).map(|found| found.into_iter().next())
    };
    let made = objects.clone();
    let stock = WindowMenus::get(&objects)?;
    let provider = MenuProviderHandlers {
        items: Some(Box::new(move |g: &Gnoblin, id: String| {
            let mut entries = match find(g, &id)? {
                Some(window) => stock.default_items(&window)?,
                None => Vec::new(),
            };
            let copy = MenuEntry::new(&made, "Copy title")?;
            copy.set_run(move |g, target: String| {
                if let Some(window) = find(g, &target)? {
                    g.spawn(["wl-copy".to_string(), window.title()?])?;
                }
                Ok(())
            })?;
            entries.insert(entries.len() - 1, copy);
            Ok(entries)
        })),
        ..Default::default()
    }
    .implement(&objects)?;
    menus.set_provider(&provider)?;
    // The service holds the provider from here on.
    std::mem::forget(provider);
    menus.start()?;
    Ok(())
}
```

`default_items(client)` is the stock list, so a provider can add to it. Right-click a titlebar and Copy title sits above Close.
The entry runs `wl-copy`, so install it first.

## Draw your own menu

Every request ends in the provider's `show` method, with the window and the anchor in global coordinates. Give a provider a
`show` method to draw something else in place of the library's card. A menu you draw yourself should take the keyboard, close
on a press elsewhere, and be `secure` when the window is, as the stock menu does.

```rust
use std::rc::Rc;

use gnoblin::{ClientQuery, Gnoblin};
use gnoblin::std::{MenuProviderHandlers, PointerKind, Text, UiBox, UiBoxOptions, WindowMenus};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let made = objects.clone();
    let provider = MenuProviderHandlers {
        show: Some(Box::new(move |g: &Gnoblin, id: String, x: f64, y: f64| {
            let query = ClientQuery { id: Some(id), ..Default::default() };
            let Some(window) = g.find_clients_with(&query)?.into_iter().next() else {
                return Ok(());
            };
            let card = Rc::new(UiBox::new_with(
                &made,
                UiBoxOptions {
                    x: Some(x),
                    y: Some(y),
                    width: Some(160.0),
                    height: Some(36.0),
                    radius: Some(8.0),
                    fill: Some("#1e1e2e".to_string()),
                    secure: Some(window.secure()?),
                    ..Default::default()
                },
            )?);
            let label = Text::new(&made)?;
            label.set_text("Close")?;
            label.set_size(14.0)?;
            card.add(&label.as_canvas()?)?;
            let pressed = Rc::clone(&card);
            card.set_on_pointer(move |_, event| {
                if event.kind == PointerKind::Press {
                    pressed.destroy()?;
                    window.close()?;
                }
                Ok(true)
            })?;
            card.mount_top()?;
            // The compositor's tree holds the card from here on.
            std::mem::forget(Rc::clone(&card));
            Ok(())
        })),
        ..Default::default()
    }
    .implement(&objects)?;
    let menus = WindowMenus::get(&objects)?;
    menus.set_provider(&provider)?;
    // The service holds the provider from here on.
    std::mem::forget(provider);
    menus.start()?;
    Ok(())
}
```

Without `WindowMenus::start()` the compositor still sends the requests and nothing answers them.

To answer a request without the menu service, add a `RequestListener` to `WindowState` and `take()` the `menu` request
yourself. Answering it stops the stock menu. Use the window's own id for other operations, because focus may have moved
while the menu was open.

`current` on `WindowMenus` is the open card, and `on_current_changed` tells you when one opens. The source tree has working
plugins in `examples/29-native-menus` and `examples/32-native-policy`.

The reference has every member: [WindowMenus](/reference/std/window-menus), [MenuProvider](/reference/std/types/menus#menu_provider),
[MenuEntry](/reference/std/menu-entry) and [RequestListener](/reference/std/types/policy#request_listener).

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
a plugin of your own. The client's `kill()` method is the call behind Force quit. See
[NotRespondingAlerts](/reference/std/not-responding-alerts).
