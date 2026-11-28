# Window menu

The stock shell draws two small dialogs that belong to a window: the window menu, and the alert for a window that has stopped
answering. Both are the shell's own interface, so your [shell file](/guides/configuration-files) can change what they offer
or draw its own. Each has a switch: leave `WindowMenus` `start()` or `NotRespondingAlerts` `start()` out of your shell file.

## Open the menu

The menu opens when:

- You right-click a titlebar. The titlebar runs the seat's `right_click` action, which is `menu` by default.
- A client calls `xdg_toplevel.show_window_menu` with a serial the compositor gave it on an input event. A request with any
  other serial is ignored, because a menu takes the keyboard and a client could otherwise steal it.
- You press the window-menu key.
- A program calls `window.request_menu`.

The compositor sends each of these to the shell as a `menu` request on the window, with the anchor in global logical coordinates.
While a shell holds the tree, no `menu_requested` signal goes out, so a second program does not open a second menu over the
shell's.

A program that is not a shell hears the request as the `gnoblin.window.menu_requested` signal. It carries:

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
- The pointer selects the entry it is over, and a left click runs it. A press anywhere else closes the menu and is not passed
  on.

Only one menu is open at a time, and asking for another closes the first. The menu also closes when its window closes, when the
session locks and when the not-responding alert opens. None opens while the session is locked.

The menu for a `secure` window is `secure`, so a screen capture masks it. The menu takes the keyboard while it is open and gives
it back on close.

### Move and Resize

Move and Resize use the keyboard:

- The arrow keys move the window by 16 pixels, or grow and shrink it for Resize, never below 120 by 80.
- Return, Enter or Space keeps the new place, and Escape puts the window back.
- The window stays inside the work area. The mode ends when the window closes or the session locks.
- It does not start for a window that is fullscreen, maximised, tiled or not showing. A snapped window is unsnapped first.

Start the library's modes with `Repositioning` `start()`, or give the service a function of your own through its `moveWithKeys`
and `resizeWithKeys` members:

::: tabs

```typescript
import { Repositioning } from "gnoblin-std";
import type {} from "gnoblin-std";

Repositioning.get().start();
```

```python
from gnoblin.std import Repositioning

Repositioning.get().start()
```

```rust
use gnoblin_std::Repositioning;
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    Repositioning::get(&g.objects()?.std()?)?.start()?;
    Ok(())
}
```

:::

## Change what the menu offers

Give the menu a menu provider in your shell file. Its `items` method takes a window's id, as text, and returns the list of
entries to show. Each entry is a `MenuEntry`: a label and any of these:

| Field            | Meaning                                                                       |
| ---------------- | ----------------------------------------------------------------------------- |
| `run`            | A function that receives the window's id. It runs after the menu has closed.  |
| `enabled`        | `false` shows the entry dim, and the keyboard skips it.                       |
| `checked`        | `true` shows a tick.                                                          |
| `submenu`        | A list of entries. Use it instead of `run`.                                   |
| `submenuEntries` | A function that takes the window's id and returns the entries of the submenu. |
| `separator`      | `true` draws a rule between groups. An entry with `separator` has no label.   |

::: tabs

```typescript
import { Gnoblin } from "gnoblin-core";
import { MenuEntry, MenuProvider, WindowMenus } from "gnoblin-std";
import type {} from "gnoblin-std";

const clients = Gnoblin.get().clients;
const menus = WindowMenus.get();

class CopyTitle extends MenuProvider {
    items(id: string): MenuEntry[] {
        const window = clients.get(id);
        const entries = window === undefined ? [] : menus.defaultItems(window);
        const copy = new MenuEntry("Copy title");
        copy.run = (target: string) => {
            gnoblin.spawn(["wl-copy", clients.get(target)?.title ?? ""]);
        };
        entries.splice(entries.length - 1, 0, copy);
        return entries;
    }
}

menus.provider = new CopyTitle();
menus.start();
```

```python
from gnoblin import ClientQuery, Gnoblin
from gnoblin.std import MenuEntry, MenuProvider, WindowMenus


class CopyTitle(MenuProvider):
    def items(self, client: str) -> list[MenuEntry]:
        clients = Gnoblin.get().find_clients(ClientQuery(id=client))
        window = clients[0] if clients else None
        entries = [] if window is None else WindowMenus.get().default_items(window)
        copy = MenuEntry("Copy title")

        def run(target: str) -> None:
            found = Gnoblin.get().find_clients(ClientQuery(id=target))
            title = found[0].title if found else ""
            Gnoblin.get().spawn(["wl-copy", title])

        copy.run = run
        entries.insert(len(entries) - 1, copy)
        return entries


menus = WindowMenus.get()
menus.provider = CopyTitle()
menus.start()
```

```rust
use std::rc::Rc;

use gnoblin_core::{ClientQuery, Gnoblin};
use gnoblin_std::{MenuEntry, MenuProviderHandlers, WindowMenus};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let objects = g.objects()?.std()?;
    let menus = WindowMenus::get(&objects)?;
    let core = Rc::new(g.objects()?);
    let model_for_find = core.clone();
    let find = move |id: &str| {
        let query = ClientQuery { id: Some(id.to_string()), ..Default::default() };
        Gnoblin::get(&model_for_find)
            .and_then(|model| model.find_clients(Some(&query)))
            .map(|found| found.into_iter().next())
    };
    let find_on_run = find.clone();
    let made = objects.clone();
    let stock = WindowMenus::get(&objects)?;
    let provider = MenuProviderHandlers {
        items: Some(Box::new(move |id: String| {
            let mut entries = match find(&id)? {
                Some(window) => stock.default_items(&window)?,
                None => Vec::new(),
            };
            let copy = MenuEntry::new(&made, "Copy title")?;
            let find = find_on_run.clone();
            let model = Gnoblin::get(&core)?;
            copy.set_run(move |target: String| {
                if let Some(window) = find(&target)? {
                    model.spawn(&["wl-copy".to_string(), window.title()?], None)?;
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

:::

`defaultItems(client)` is the stock list, so a provider can add to it. Right-click a titlebar and Copy title sits above Close.
The entry runs `wl-copy`, so install it first.

## Draw your own menu

Every request ends in the provider's `show` method, with the window and the anchor in global coordinates. Give a provider a
`show` method to draw something else in place of the library's card. A menu you draw yourself should take the keyboard, close
on a press elsewhere, and be `secure` when the window is, as the stock menu does.

::: tabs

```typescript
import { Gnoblin } from "gnoblin-core";
import { Box, MenuProvider, Text, WindowMenus } from "gnoblin-std";
import type {} from "gnoblin-std";

const clients = Gnoblin.get().clients;

class OwnMenu extends MenuProvider {
    show(id: string, x: number, y: number): void {
        const client = clients.get(id);
        if (client === undefined) return;
        const card = new Box({ x, y, width: 160, height: 36, radius: 8, fill: "#1e1e2e", secure: client.secure });
        card.add(new Text({ text: "Close", size: 14 }));
        card.onPointer = (event) => {
            if (event.kind === "press") {
                card.destroy();
                client.close();
            }
            return true;
        };
        card.mountTop();
    }
}

const menus = WindowMenus.get();
menus.provider = new OwnMenu();
menus.start();
```

```python
from gnoblin import ClientQuery, Gnoblin
from gnoblin.std import Box, MenuProvider, Text, WindowMenus


class OwnMenu(MenuProvider):
    def show(self, client: str, x: float, y: float) -> None:
        found = Gnoblin.get().find_clients(ClientQuery(id=client))
        if not found:
            return
        window = found[0]
        card = Box(x=x, y=y, width=160, height=36, radius=8, fill="#1e1e2e", secure=window.secure)
        card.add(Text(text="Close", size=14))

        def on_pointer(event) -> bool:
            if event.kind == "press":
                card.destroy()
                window.close()
            return True

        card.on_pointer = on_pointer
        card.mount_top()


menus = WindowMenus.get()
menus.provider = OwnMenu()
menus.start()
```

```rust
use std::rc::Rc;

use gnoblin_core::{ClientQuery, Gnoblin};
use gnoblin_std::{MenuProviderHandlers, PointerKind, Text, UiBox, UiBoxOptions, WindowMenus};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let objects = g.objects()?.std()?;
    let core = Rc::new(g.objects()?);
    let made = objects.clone();
    let provider = MenuProviderHandlers {
        show: Some(Box::new(move |id: String, x: f64, y: f64| {
            let query = ClientQuery { id: Some(id), ..Default::default() };
            let Some(window) = Gnoblin::get(&core)?.find_clients(Some(&query))?.into_iter().next() else {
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
            card.set_on_pointer(move |event| {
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

:::

Without `WindowMenus` `start()` the compositor still sends the requests and nothing answers them.

To answer a request without the menu service, add a `RequestListener` to `WindowState` and handle the `menu` request yourself:
`handle()` in TypeScript and Python, `take()` in Rust. Answering it stops the stock menu. Use the window's own id for other
operations, because focus may have moved while the menu was open.

`WindowMenus` `current` is the open card, and `currentChanged` (`on_current_changed` in Rust) tells you when one opens. The
source tree has working shells in `examples/29-native-menus` and `examples/32-native-policy`.

The reference has every member: [WindowMenus](/reference/std/window-menus), [MenuProvider](/reference/std/types/menus#menu_provider),
[MenuEntry](/reference/std/menu-entry) and [RequestListener](/reference/std/types/policy#request_listener).

## The not-responding alert

The compositor pings each client that has a window. A client that leaves a ping unanswered for longer than the
`check-alive-timeout` (5000 ms by default; 0 turns the pings off) has its windows marked `unresponsive`. The stock shell looks
at the windows once a second and opens an alert for each one that has stopped answering:

- **Wait** closes the alert. It does not come back for that window until the window has answered a ping and then stopped
  answering again. It is the default, and Escape chooses it.
- **Force quit** kills the window's process. It does nothing for the first half second, so a click or key already on its way
  cannot press it. The compositor refuses its own process, init, and a process that is not the one that opened the window.

The alert takes the keyboard and gives it back when it closes. It is `secure` when the window is, closes by itself when the window
answers again or goes, and does not open while the session is locked.

To turn it off, leave `NotRespondingAlerts` `start()` out of your shell file. To draw your own alert, turn it off and read the
window's `unresponsive` property yourself. The client's `kill()` method is the call behind Force quit. See
[NotRespondingAlerts](/reference/std/not-responding-alerts).
