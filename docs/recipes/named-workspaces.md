# Named workspaces

Give workspaces stable IDs, send new editor windows to one, and bind keys that show a workspace or move the focused window to
one. Put this in your [shell file](/guides/configuration-files). The three languages do the same thing. Replace the example app
ID with the value `gnoblinctl window list --json` prints:

::: tabs

```typescript
import { gnoblin } from "gnoblin-core";
import { FloatingLayout, MasterStackLayout, MonocleLayout, Workspace, Workspaces } from "gnoblin-std";

const workspaces = Workspaces.get();
const layouts = {
    write: new MonocleLayout(),
    research: new MasterStackLayout(),
    review: new FloatingLayout(),
    other: new FloatingLayout(),
};
const names = { write: "Write", research: "Research", review: "Review", other: "Other" };
const ids = ["write", "research", "review", "other"] as const;

ids.forEach((id, index) => {
    workspaces.add(new Workspace(id, { name: names[id], layout: layouts[id] }));
    gnoblin.input.primary.bind(`Super+${index + 1}`, () => {
        workspaces.byId(id)?.show();
    });
});

gnoblin.clients.on("added", (client) => {
    const write = workspaces.byId("write");
    if (client.appId === "org.gnome.TextEditor" && write !== undefined) {
        client.moveToWorkspace(write);
    }
});

gnoblin.input.primary.bind("Super+Shift+w", () => {
    const write = workspaces.byId("write");
    const focused = gnoblin.input.focusedClient;
    if (write !== undefined && focused !== undefined) {
        focused.moveToWorkspace(write);
    }
});
```

```python
from gnoblin import Gnoblin
from gnoblin.std import FloatingLayout, MasterStackLayout, MonocleLayout, Workspace, Workspaces

gnoblin = Gnoblin.get()
workspaces = Workspaces.get()
layouts = {
    "write": MonocleLayout(),
    "research": MasterStackLayout(),
    "review": FloatingLayout(),
    "other": FloatingLayout(),
}
names = {"write": "Write", "research": "Research", "review": "Review", "other": "Other"}
ids = ["write", "research", "review", "other"]


def show(id):
    def run(_event) -> None:
        workspaces.show_by_id(id)

    return run


for index, id in enumerate(ids):
    workspaces.add(Workspace(id, name=names[id], layout=layouts[id]))
    gnoblin.input.primary.bind(f"Super+{index + 1}", show(id))


def move_to(client, workspace) -> bool:
    return client.move_to_workspace(workspace)


@gnoblin.clients.on("added")
def place_editor(client) -> None:
    write = workspaces.by_id("write")
    if client.app_id == "org.gnome.TextEditor" and write is not None:
        move_to(client, write)


def send_to_write(_event) -> None:
    write = workspaces.by_id("write")
    focused = gnoblin.input.focused_client
    if write is not None and focused is not None:
        move_to(focused, write)


gnoblin.input.primary.bind("Super+Shift+w", send_to_write)
```

```rust
use std::rc::Rc;

use gnoblin_core::{Client, Gnoblin};
use gnoblin_std::{FloatingLayout, MasterStackLayout, MonocleLayout, Workspace, WorkspaceOptions, Workspaces};
use gnoblin_std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {
    let objects = g.objects()?.std()?;
    let workspaces = Workspaces::get(&objects)?;
    let model = Gnoblin::get(&g.objects()?)?;
    let input = model.input()?;
    let seat = input.primary()?;

    let layouts = [
        ("write", "Write", MonocleLayout::new(&objects)?.as_layout()?),
        ("research", "Research", MasterStackLayout::new(&objects)?.as_layout()?),
        ("review", "Review", FloatingLayout::new(&objects)?.as_layout()?),
        ("other", "Other", FloatingLayout::new(&objects)?.as_layout()?),
    ];
    for (index, (id, name, layout)) in layouts.into_iter().enumerate() {
        let workspace = Workspace::new_with(
            &objects,
            id,
            WorkspaceOptions { name: Some(name.to_owned()), layout: Some(layout), ..Default::default() },
        )?;
        workspaces.add(&workspace)?;
        seat.bind(
            &format!("Super+{}", index + 1),
            Some(move |_event| {
                workspace.show(None)?;
                Ok(true)
            }),
            None,
        )?;
    }

    let clients = model.clients()?;
    let workspaces = Workspaces::get(&objects)?;
    let workspaces_for_bind = Workspaces::get(&objects)?;
    clients
        .on_added(move |client: Client, _collection| {
            let write = workspaces.by_id("write").ok().flatten();
            if let Some(write) = write
                && client.app_id().is_ok_and(|app_id| app_id == "org.gnome.TextEditor")
            {
                let _ = client.move_to_workspace(&write);
            }
        })?
        .keep();

    seat.bind(
        "Super+Shift+w",
        Some(move |_event| {
            if let (Some(focused), Some(write)) = (input.focused_client()?, workspaces_for_bind.by_id("write")?) {
                focused.move_to_workspace(&write)?;
            }
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
```

:::

Each workspace declares a stable id. The id is what keys and code refer to, and `byId` answers nothing for an id you
did not declare.

| Argument or option | Accepted value                    | Meaning                                                                              |
| ------------------ | --------------------------------- | ------------------------------------------------------------------------------------ |
| id                 | Required, unique non-empty string | Stable workspace identity used by code and keys.                                     |
| `name`             | A string; defaults to the id      | Label shown for the workspace.                                                       |
| `layout`           | A layout object                   | How the windows of the workspace are arranged. See [Workspaces](/guides/workspaces). |

Adding a workspace whose id is already in the list is refused, so keep the ids unique. Your file replaces the stock
workspaces, so keep at least one. `Super+1` to `Super+4` show the four workspaces, and `Super+Shift+w` moves the focused
window to `write` without showing it.

`client.moveToWorkspace(write)` (`move_to_workspace` in Python and Rust) moves the window and answers whether it moved. It does not move a fullscreen client or a
dialog, so check the result if the window must end up on `write`.

To route several apps, keep a table of app IDs and workspace IDs, such as `{ "org.mozilla.firefox": "web" }`, and look the workspace
up in the `added` listener.

- A `ClientCollectionListener` added with `addListener` also hears the windows that are already open, so they move too.
- An app ID matches as a whole string. To match a prefix, use `startsWith` in TypeScript, `startswith` in Python or `starts_with`
  in Rust.
- Placement happens when a window is added. You can move the window afterwards, and the rule does not run again for it.

See [Workspaces](/guides/workspaces) and [Window rules](/guides/window-rules#send-a-window-to-a-workspace).
