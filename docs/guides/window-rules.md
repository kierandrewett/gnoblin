# Window rules

A window rule is code in a [plugin](/write-a-plugin) that runs for each window that matches.
Gnoblin has no rule table, and `config.kdl` has no rules: you listen for new windows and decide in a closure what to do with
each one.

## Add a rule

This maximises every editor window:

```rust
use gnoblin::{Client, ClientCollection, Gnoblin};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.clients()?
        .on_added(|_, client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Editor" {
                let _ = client.set_maximised(true);
            }
        })?
        .keep();
    Ok(())
}
```

`on_added` runs when a window opens. It does not run for windows already open when the plugin loads, so a reload applies a rule only
to windows opened after it. To react when a title or app ID changes after the window opens, listen for that change on the
window itself.

## Choose what to match

A rule is an `if` on a property of the window:

| Property | Read with          |
| -------- | ------------------ |
| App ID   | `client.app_id()?` |
| Title    | `client.title()?`  |

Use the app ID to match an application across all its windows. Use the title to target one document or page. A title
changes as the document does, so a title match can stop matching later. To list the app IDs and titles of open windows, run
`gnoblinctl window list --json`.

The other properties of a window, and what each one accepts, are on the [Client](/reference/core/client) page.

## Defaults first, then exceptions

Code runs in the order you wrote it, and a later statement overrides an earlier one. Set the general rule first and the rule
for one app after it. This sets a default opacity for every window and maximises only the editor:

```rust
use gnoblin::{Client, ClientCollection, Gnoblin};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let clients = g.clients()?;
    clients.style()?.set_opacity(1.0)?;
    clients
        .on_added(|_, client: Client, _clients: ClientCollection| {
            let _ = client.set_maximised(false);
            if client.app_id().unwrap_or_default() == "org.gnome.TextEditor" {
                let _ = client.set_maximised(true);
            }
        })?
        .keep();
    Ok(())
}
```

The first statement and the first line of the listener apply to every window. The `if` changes only the editor. For rules
that change how a window looks, set a [style on a selection](/guides/window-effects#choose-which-windows) and not a
listener.

## Send a window to a workspace

Declare a workspace, then move a matching window to it. Look the workspace up by id and handle the case where it is missing:

```rust
use gnoblin::{Client, ClientCollection, Gnoblin};
use gnoblin::std::{Workspace, Workspaces};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let code = Workspace::new(&objects, "code")?;
    Workspaces::get(&objects)?.add(&code)?;
    g.clients()?
        .on_added(move |_, client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Editor" {
                let _ = client.move_to_workspace(&code);
            }
        })?
        .keep();
    Ok(())
}
```

`by_id` returns nothing for a workspace you did not add, so check before you move a window to it. To
route several apps to workspaces from one table, see [Named workspaces](/recipes/named-workspaces).

## Float and secure windows

A listener can mark a window floating, so a tiling layout leaves it where it is, and secure, so screen captures mask it:

```rust
use gnoblin::{Client, ClientCollection, Gnoblin};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.clients()?
        .on_added(|_, client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Player" {
                let _ = client.set_secure(true);
                let _ = client.set_floating(true);
            }
        })?
        .keep();
    Ok(())
}
```

## Focus and raise

The library's focus policy runs only when a plugin starts it with `FocusPolicy::get(&objects)?.start()?`. The bundled
`window-state` plugin starts it. With no plugin starting it, no window takes the keyboard: a new window is not focused and
a click does not move the focus.

The policy follows the [window-management section](/guides/window-management#focus) of `config.kdl`: by default a click
focuses and raises a window, and a window that a launcher started does not take focus from the one you are using.

The [FocusPolicy](/reference/std/focus-policy) page lists the focus modes:

- `click`: a click focuses a window.
- `sloppy`: the window under the pointer takes focus.
- `follow-mouse`: focus moves on entry only.

A plugin that decides focus itself does not start the policy. Turn `window-state` off in `config.kdl` so that only your
plugin moves the keyboard; that also stops `window-state` answering a window's requests to maximise, minimise, go
fullscreen, close, move or resize.

A window that draws its own titlebar handles titlebar clicks itself, and GTK apps usually do. On a titlebar Gnoblin draws,
the clicks do what the [window-management section](/guides/window-management#titlebar-clicks) says: by default a double
click toggles maximise and a right click opens the [window menu](/guides/window-menu).

## Next: window effects

[Window effects](/guides/window-effects) sets opacity, corners, shadows and blur on the windows a rule picks.
