# Window rules

A window rule is code in your [shell file](/guides/configuration-files) that runs for each window that matches. Gnoblin has
no rule table. You listen for new windows and decide in a function what to do with each one.

## Add a rule

This maximises every editor window:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";

gnoblin.clients.on("added", (client) => {
    if (client.appId === "org.example.Editor") {
        client.maximised = true;
    }
});
```

```python
from gnoblin import Gnoblin


@Gnoblin.get().clients.on("added")
def rule(client):
    if client.app_id == "org.example.Editor":
        client.maximised = True
```

```rust
use gnoblin_core::{Client, ClientCollection, Gnoblin};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let clients = Gnoblin::get(&g.objects()?)?.clients()?;
    clients
        .on_added(|client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Editor" {
                let _ = client.set_maximised(true);
            }
        })?
        .keep();
    Ok(())
}
```

:::

`added` runs when a window opens. It does not run for windows already open when the file loads, so a save applies a rule only
to windows opened after it. To react when a title or app ID changes after the window opens, listen for that change on the
window itself.

## Choose what to match

A rule is an `if` on a property of the window:

| Property | TypeScript     | Python          | Rust               |
| -------- | -------------- | --------------- | ------------------ |
| App ID   | `client.appId` | `client.app_id` | `client.app_id()?` |
| Title    | `client.title` | `client.title`  | `client.title()?`  |

Use the app ID to match an application across all its windows. Use the title to target one document or page. A title
changes as the document does, so a title match can stop matching later. To list the app IDs and titles of open windows, run
`gnoblinctl window list --json`.

The other properties of a window, and what each one accepts, are on the [Client](/reference/core/client) page.

## Defaults first, then exceptions

Code runs in the order you wrote it, and a later statement overrides an earlier one. Set the general rule first and the rule
for one app after it. This sets a default opacity for every window and maximises only the editor:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";
import "gnoblin-std";

gnoblin.clients.style.opacity = 1;

gnoblin.clients.on("added", (client) => {
    client.maximised = false;
    if (client.appId === "org.gnome.TextEditor") {
        client.maximised = true;
    }
});
```

```python
from gnoblin import Gnoblin
from gnoblin.std import ClientCollectionAugment


ClientCollectionAugment.get().style(Gnoblin.get().clients).opacity = 1.0


@Gnoblin.get().clients.on("added")
def rule(client):
    client.maximised = False
    if client.app_id == "org.gnome.TextEditor":
        client.maximised = True
```

```rust
use gnoblin_core as gnoblin;
use gnoblin_core::{Client, ClientCollection, Gnoblin};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let clients = Gnoblin::get(&g.objects()?)?.clients()?;
    clients.style()?.set_opacity(1.0)?;
    clients
        .on_added(|client: Client, _clients: ClientCollection| {
            let _ = client.set_maximised(false);
            if client.app_id().unwrap_or_default() == "org.gnome.TextEditor" {
                let _ = client.set_maximised(true);
            }
        })?
        .keep();
    Ok(())
}
```

:::

The first statement and the first line of the listener apply to every window. The `if` changes only the editor. For rules
that change how a window looks, set a [style on a selection](/guides/window-effects#choose-which-windows) and not a
listener.

## Send a window to a workspace

Declare a workspace, then move a matching window to it. Look the workspace up by id and handle the case where it is missing:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";
import { Workspace, Workspaces } from "gnoblin-std";

Workspaces.get().add(new Workspace("code"));

gnoblin.clients.on("added", (client) => {
    if (client.appId !== "org.example.Editor") {
        return;
    }
    const code = Workspaces.get().byId("code");
    if (code !== undefined) {
        client.moveToWorkspace(code);
    }
});
```

```python
from gnoblin import Gnoblin
from gnoblin.std import Workspace, Workspaces

code = Workspace("code")
Workspaces.get().add(code)


@Gnoblin.get().clients.on("added")
def rule(client):
    if client.app_id == "org.example.Editor":
        client.move_to_workspace(code)
```

```rust
use gnoblin_core::{Client, ClientCollection, Gnoblin};
use gnoblin_std::{Workspace, Workspaces};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let objects = g.objects()?.std()?;
    let code = Workspace::new(&objects, "code")?;
    Workspaces::get(&objects)?.add(&code)?;
    let clients = Gnoblin::get(&g.objects()?)?.clients()?;
    clients
        .on_added(move |client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Editor" {
                let _ = client.move_to_workspace(&code);
            }
        })?
        .keep();
    Ok(())
}
```

:::

`by_id` returns nothing for a workspace you did not add (`byId` in TypeScript), so check before you move a window to it. To
route several apps to workspaces from one table, see [Named workspaces](/recipes/named-workspaces).

## Float and secure windows

A listener can mark a window floating, so a tiling layout leaves it where it is, and secure, so screen captures mask it:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";

gnoblin.clients.on("added", (client) => {
    if (client.appId === "org.example.Player") {
        client.secure = true;
        client.floating = true;
    }
});
```

```python
from gnoblin import Gnoblin


@Gnoblin.get().clients.on("added")
def rule(client):
    if client.app_id == "org.example.Player":
        client.secure = True
        client.floating = True
```

```rust
use gnoblin_core::{Client, ClientCollection, Gnoblin};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let clients = Gnoblin::get(&g.objects()?)?.clients()?;
    clients
        .on_added(|client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Player" {
                let _ = client.set_secure(true);
                let _ = client.set_floating(true);
            }
        })?
        .keep();
    Ok(())
}
```

:::

## Focus and raise

The library's focus policy starts when your file makes a workspace, a display or a window frame. A click focuses and raises a
window, and a window that a launcher started does not take focus from the one you are using.

The [FocusPolicy](/reference/std/focus-policy) page lists the focus modes:

- `click`: a click focuses a window.
- `sloppy`: the window under the pointer takes focus.
- `follow-mouse`: focus moves on entry only.

A shell that decides focus itself calls `FocusPolicy.get().stop()` first (`FocusPolicy::get(&objects)?.stop()?` in Rust).

A window that draws its own titlebar handles titlebar clicks itself, and GTK apps usually do. On the stock titlebar a
double click toggles maximise and a right click opens the [window menu](/guides/window-menu).
