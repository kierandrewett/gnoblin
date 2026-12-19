# Named workspaces

This plugin makes four workspaces with stable IDs, sends new editor windows to one of them, and binds keys that show a
workspace or move the focused window to one.

The code is the `src/lib.rs` of a [plugin](/write-a-plugin). The plugin makes the workspaces and binds `Super+1` to
`Super+4` itself, so turn the bundled `workspace-switcher` off beside its block in `config.kdl`:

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
use gnoblin::stdlib::{FloatingLayout, MasterStackLayout, MonocleLayout, Workspace, WorkspaceOptions, Workspaces};
use gnoblin::stdlib::prelude::*;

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

Replace `org.gnome.TextEditor` with the app ID of your editor: `gnoblinctl window list --json` prints the app ID of every
open window.

## What the plugin does

- `Super+1` to `Super+4` show `write`, `research`, `review` and `other`.
- A new window of the editor moves to `write`.
- `Super+Shift+w` moves the focused window to `write` without showing it.

## Workspace options

`Workspace::new_with` takes an id and a `WorkspaceOptions`. A field left `None` keeps its default:

| Field    | Type             | Accepted values                            | Default             | Meaning                                  |
| -------- | ---------------- | ------------------------------------------ | ------------------- | ---------------------------------------- |
| id       | `&str`           | A non-empty string, unique in the list     | none: required      | What keys and code find the workspace by |
| `name`   | `Option<String>` | Any string; an empty one reads as the id   | the id              | The name people see                      |
| `layout` | `Option<Layout>` | A layout object, such as a `MonocleLayout` | the floating layout | How the workspace places its windows     |

- `workspaces.add` refuses a workspace whose id is already in the list.
- `by_id` answers `None` for an id that no workspace has.
- With `workspace-switcher` off, this plugin's workspaces are the only ones, so add at least one.

[Workspaces](/guides/workspaces) lists the layouts and the other options.

## Route more apps

`client.move_to_workspace(&write)` answers whether the window moved. It does not move a fullscreen window or a dialog,
so check the answer when the window must end up on `write`.

To route several apps, keep a table of app IDs and workspace IDs, such as `[("org.mozilla.firefox", "web")]`, and look
the workspace up in the `on_added` handler:

- An app ID matches as a whole string. To match a prefix, use `starts_with`.
- The handler runs once, when a window is added. A window you move afterwards stays where you put it.
- A `ClientCollectionListener` added with `add_listener` also hears the windows that are already open, so they move too.

Two ways need no code: the `workspace-switcher` plugin
[declares named workspaces](/guides/workspaces#declare-the-workspaces), and the `workspace` setting of
[Window rules](/guides/window-rules#settings) sends an app to one.

## Next: dim unfocused windows

[Dim unfocused windows](/recipes/dim-unfocused-windows) is a plugin that fades every window you are not using.
