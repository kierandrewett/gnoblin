# Concepts

The ideas the API reference assumes. Read this page once; every class page uses these words.

## Objects

The desktop is a tree of objects: windows, workspaces, outputs, seats, processes and the session. Each object has three kinds of member:

- **Properties** are values you read, and some you write.
- **Methods** are calls.
- **Events** are things the object tells you about.

A plugin names one crate, `gnoblin`. Its root holds the compositor's own objects, and a plugin can use them alone. `gnoblin::std` adds the desktop above them: workspaces, layouts, window policy, styles and the scene. `gnoblin::services` adds what the system tells a plugin, such as the battery.

A read returns a live object or a plain value. A write to a live object asks the compositor, and the next read shows the result. An object's `id` names it in errors, as in `Client#7`.

## Handles and generations

An object you hold is a handle to one of the compositor's. When the thing it stands for ends, such as a window that closed, a call on the handle fails with `not_found`.

Each load of your plugin is a generation. A reload starts a new one, and the old one ends: its listeners, bindings, timers, idle watches and holds are removed, so nothing runs twice. A handle left over from the old generation fails with `invalid_state`. Fetch objects again when the entry function runs.

## Listeners

A listener hears the events of the object it is attached to. A listener has one optional closure for each event, and each closure gets the object first and the event's own values after it.

- Every closure is optional.
- Adding the same listener twice has no effect, and removing one that is not attached is ignored.
- A closure that fails is reported, and the other listeners still run.
- To hear one event only, subscribe to it by name instead, such as `on_bell`.

A shortcut is not a listener. A key chord is a binding that runs your function.

## Timers

`g.timers()?.after(ms, f)` runs `f` once, `ms` milliseconds from now, as soon as that time has passed. `ms` is from 0 to a day (86400000).

- A plugin may have 1024 timers pending. The next call fails with `busy`.
- A reload cancels the timers of the old generation.
- A timer that fails is reported, and the next one still runs.

## Errors

A call that cannot be made fails with one of the [error codes](/reference/errors).

- A call the library refuses returns `Err(Fail)`. It has a `code` and a `target`.
- A plugin branches on the code, or passes the failure on with `?`.

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Workspace, WorkspaceOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let workspace = Workspace::new_with(&objects, "main", WorkspaceOptions::default())?;
    if let Err(fail) = g.workspaces()?.add(&workspace) {
        g.spawn(["notify-send", &format!("Cannot add the workspace: {fail}")])?;
    }
    Ok(())
}
```

A second workspace with the id `main` shows a notification instead of stopping the plugin.

The target is `Class#id.member`, such as `Client#7.close`. A class function or a constructor gives `Class.member`, such as `InputContext.new`. The message begins with the target.

| Failure                                                                | Code             |
| ---------------------------------------------------------------------- | ---------------- |
| A window or object that has closed, or a name the object does not have | `not_found`      |
| A second object with an id, name or trigger that is taken              | `already_exists` |
| An object not added yet, a transition not being staged, an old handle  | `invalid_state`  |
| A property or a collection that cannot be written                      | `read_only`      |
| A member that is named and not implemented, or cannot animate          | `unsupported`    |
| A request the compositor refuses with no more specific word            | `denied`         |
| A single holder, or an object in use by a call that is running         | `busy`           |
| No seat, or an owner that does not answer                              | `unavailable`    |
| A fault of the plugin host, or a panic it caught                       | `internal`       |

`cancelled`, `timed_out` (also from logind) and `config_rejected` (from the configuration) are not raised by a call on an object.

An object that holds state of its own is in use while a call about it runs. What its callback may do depends on the call:

- A call that changes the state, such as setting `Workspace.layout`: the callback cannot call the object back. It gets `busy` and the call goes on.
- A call that only reads: the callback may read the object's properties and call its other members that only read. A layout's `find_split` may read the `Workspace` that runs it.

### Member names in a refusal

A refusal names the member by the schema's name, such as `compositor_settings.user_shaders`, and the target follows the same spelling: `Keyboard#1.repeat_rate`.

A member that the std library adds to a core class names that class: `Gnoblin.request_transition`.

## Handler errors and time budgets

Your code runs on the plugin host, one thread that every plugin of the session shares, between frames. A listener, key handler, event handler or timer that fails or panics is reported once per site, with the file, line and column. The handler stays attached and the next one runs.

A site is the place the handler failed, so a handler that fails on every event is reported on the first and not again.

Native code cannot be interrupted, so a slow call is counted instead:

- A listener, handler, timer or export call that runs past 2000 ms is a strike against your plugin, logged with the plugin, the registration and the generation.
- An entry function that runs past 5000 ms does not take over a reload: the generation that was serving keeps serving.

Three strikes within 30 seconds make the plugin degraded: its generation retires, and it starts again after a back-off of 1, 2, then at most 4 seconds, or at the next save of `config.kdl`. A third degradation within 30 seconds marks it failed.

A call that never returns holds the plugin host, so every plugin stops receiving events until it returns. The compositor keeps running. [Slow callbacks](/write-a-plugin#slow-callbacks) has the details.

A [hook](/reference/hooks) is the exception: an input filter, a hit test, a frame hook or a protocol a plugin serves runs on the compositor's own thread, inside its input, pick or frame path. Its budget is 1 or 2 ms, an overrun is logged with the plugin's name, and a hook that never returns hangs the compositor itself.

What a library did not apply (a style property, or an output profile the compositor refuses) is written to the log as a warning, the first of each once per reload. Read the log with `gnoblinctl log --follow`.

## Spelling

| Member                 | Rust                       |
| ---------------------- | -------------------------- |
| Property               | `app_id()`                 |
| Method                 | `reload_config()`          |
| Event listener         | `on_title_changed` closure |
| Failure code           | `fail.code()`              |
| Add a listener         | `add_listener(&listener)`  |
| Subscribe to one event | `on_bell(fn)?.keep()`      |

Every time is in milliseconds: durations, delays, timeouts and the clocks. The one exception is a drag event's `delta_time`, which is in seconds. Easings are the CSS names.

A call returns a `Result`. A subscription returns a `Listener` that stops listening when it is dropped; call `keep()` to hold it for as long as the plugin runs.

## Settings

A plugin's settings are the keys of its own block in `config.kdl`. The root has four calls for them, outside the classes of this reference:

| Call                      | What it does                                                                                                                                                                                         |
| ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `config()`                | The block as the user wrote it: a `config::Block` of `config::Node`s, each with its arguments, properties, children and `place()` (file and line). The host's keys (`enabled`, `path`) are left out. |
| `on_config(f)`            | Runs `f` with the new block when a save of `config.kdl` changes the plugin's keys. A plugin with no such callback is reloaded instead.                                                               |
| `report_config(problem)`  | Logs a wrong setting as a warning, `FILE:LINE: message`. A node's typed readers (`bool`, `int`, `float`, `string`, `strings`) and `unknown(keys)` return these problems.                             |
| `call_export(name, args)` | Calls the export that holds `name` now and returns its answer in words, as `gnoblinctl plugin call` prints it.                                                                                       |

`gnoblinctl config validate` checks the host's keys of a plugin's block, not the plugin's own: a plugin checks its settings when it reads them.

## Versions

Every entry in the reference says which version of the API added it.

A plugin built for ABI 1.0 keeps running when the libraries upgrade to a later 1.x. A plugin built against a later minor than the core it finds still loads, and a member the older core lacks fails with `unsupported`, so a plugin can fall back instead of failing at start.
