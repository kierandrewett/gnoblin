# Named workspaces

Give workspaces stable IDs, send new editor windows to one, and bind keys that show a workspace or move the focused window to
one. This is the `src/lib.rs` of a [plugin](/write-a-plugin). Replace the example app ID
with the value `gnoblinctl window list --json` prints.

The plugin makes the workspaces and binds `Super+1` to `Super+4` itself, so turn the bundled `workspace-switcher` off
beside its block in `config.kdl`:

```kdl
// ~/.config/gnoblin/config.kdl
workspace-switcher false
named-workspaces {
    path "~/dev/named-workspaces/target/debug/libnamed_workspaces.so"
}
```

The `src/lib.rs`:

```rust
use std::rc::Rc;

use gnoblin::{Client, Gnoblin};
use gnoblin::std::{FloatingLayout, MasterStackLayout, MonocleLayout, Workspace, WorkspaceOptions, Workspaces};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let workspaces = Workspaces::get(&objects)?;
    let seat = g.input()?.primary()?;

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
        seat.bind_with(
            &format!("Super+{}", index + 1),
            Some(move |_: &Gnoblin, _event| {
                workspace.show()?;
                Ok(true)
            }),
            None,
        )?;
    }

    let workspaces = Workspaces::get(&objects)?;
    g.clients()?
        .on_added(move |_, client: Client, _collection| {
            let write = workspaces.by_id("write").ok().flatten();
            if let Some(write) = write
                && client.app_id().is_ok_and(|app_id| app_id == "org.gnome.TextEditor")
            {
                let _ = client.move_to_workspace(&write);
            }
        })?
        .keep();

    seat.bind_with(
        "Super+Shift+w",
        Some(|g: &Gnoblin, _event| {
            if let (Some(focused), Some(write)) = (g.input()?.focused_client()?, Workspaces::get(&g.objects()?.std()?)?.by_id("write")?) {
                focused.move_to_workspace(&write)?;
            }
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
```

Each workspace declares a stable id. The id is what keys and code refer to, and `by_id` answers nothing for an id you
did not declare.

| Argument or option | Accepted value                    | Meaning                                                                              |
| ------------------ | --------------------------------- | ------------------------------------------------------------------------------------ |
| id                 | Required, unique non-empty string | Stable workspace identity used by code and keys.                                     |
| `name`             | A string; defaults to the id      | Label shown for the workspace.                                                       |
| `layout`           | A layout object                   | How the windows of the workspace are arranged. See [Workspaces](/guides/workspaces). |

Adding a workspace whose id is already in the list is refused, so keep the ids unique. With `workspace-switcher` off, this plugin's workspaces
are the only ones, so declare at least one. `Super+1` to `Super+4` show the four workspaces, and `Super+Shift+w`
moves the focused window to `write` without showing it.

The `workspace-switcher` plugin has named workspaces too, with no code: see the `workspaces` section in
[Workspaces](/guides/workspaces#declare-the-workspaces).

`client.move_to_workspace(&write)` moves the window and answers whether it moved. It does not move a fullscreen client or a
dialog, so check the result if the window must end up on `write`.

To route several apps, keep a table of app IDs and workspace IDs, such as `[("org.mozilla.firefox", "web")]`, and look the
workspace up in the `on_added` handler.

- A `ClientCollectionListener` added with `add_listener` also hears the windows that are already open, so they move too.
- An app ID matches as a whole string. To match a prefix, use `starts_with`.
- Placement happens when a window is added. You can move the window afterwards, and the rule does not run again for it.

See [Workspaces](/guides/workspaces) and the `workspace` setting in [Window rules](/guides/window-rules#settings).

## Next: dim unfocused windows

[Dim unfocused windows](/recipes/dim-unfocused-windows) is a plugin that fades every window you are not using.
