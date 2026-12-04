# Concepts

The ideas the API reference assumes. Read this page once; every class page uses these words.

## Objects

The desktop is a tree of objects: windows, workspaces, outputs, seats, processes and the session. Each object has three kinds of member:

- **Properties** are values you read, and some you write.
- **Methods** are calls.
- **Events** are things the object tells you about.

A shell module names one crate, `gnoblin`. Its root holds the compositor's own objects, and a shell is complete on them alone. `gnoblin::std` adds the desktop above them: workspaces, layouts, window policy, style and widgets. `gnoblin::services` adds what the system tells a shell, such as the battery.

A read returns a live object or a plain value. A write to a live object asks the compositor, and the next read shows the result. An object's `id` names it in errors, as in `Client#7`.

## Handles and generations

An object you hold is a handle to one of the compositor's. When the thing it stands for ends, such as a window that closed, a call on the handle fails with `not_found`.

Each load of your shell module is a generation. A reload starts a new one, and the old one ends: its listeners, bindings, timers, idle watches and holds are removed, so nothing runs twice. A handle left over from the old generation fails with `invalid_state`. Fetch objects again when the entry function runs.

## Listeners

A listener hears the events of the object it is attached to. A listener has one optional closure for each event, and each closure gets the object first and the event's own values after it.

- Every closure is optional.
- Adding the same listener twice has no effect, and removing one that is not attached is ignored.
- A closure that fails is reported, and the other listeners still run.
- To hear one event only, subscribe to it by name instead, such as `on_bell`.

A shortcut is not a listener. A key chord is a binding that runs your function.

## Timers

`g.after(ms, f)` runs `f` once, from 0 milliseconds to a day from now, at the first frame after that time.

- A shell may have 1024 timers pending. The next call fails with `busy`.
- A reload cancels the timers of the old generation.
- A timer that fails is reported, and the next one still runs.

## Errors

A call that cannot be made fails with one of the [error codes](/reference/errors).

- A call the library refuses returns `Err(Fail)`. It has a `code` and a `target`.
- A shell branches on the code, or passes the failure on with `?`.

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Workspace, WorkspaceOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    let objects = g.objects()?.std()?;
    let workspace = Workspace::new_with(&objects, "main", WorkspaceOptions::default())?;
    if let Err(fail) = model.workspaces()?.add(&workspace) {
        model.spawn(["notify-send", &format!("Cannot add the workspace: {fail}")])?;
    }
    Ok(())
}
```

A second workspace with the id `main` shows a notification instead of stopping the module.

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
| A fault of the shell itself, or a panic it caught                      | `internal`       |

`cancelled`, `timed_out` (also from logind) and `config_rejected` (from the configuration) are not raised by a call on an object.

An object that holds state of its own is in use while a call about it runs. What its callback may do depends on the call:

- A call that changes the state, such as setting `Workspace.layout`: the callback cannot call the object back. It gets `busy` and the call goes on.
- A call that only reads: the callback may read the object's properties and call its other members that only read. A layout's `find_split` may read the `Workspace` that runs it.

### Member names in a refusal

A refusal names the member by the schema's name, such as `compositor_settings.user_shaders`, and the target follows the same spelling: `Keyboard#1.repeat_rate`.

A member that the std library adds to a core class names that class: `Gnoblin.request_transition`.

## Handler errors and time budgets

Your code runs on the shell's single thread, between frames. A listener, key handler, event handler or timer that fails or panics is reported once per site, with the file, line and column. The handler stays attached and the next one runs.

A site is the place the handler failed, so a handler that fails on every event is reported on the first and not again.

A call that runs past its budget is interrupted:

- 1000 ms for a listener, handler or timer call.
- 5000 ms for each of the shell's own calls in a frame.
- 30000 ms for loading a config.

The budget counts the CPU time your code uses, so a busy machine does not fail a well-behaved handler. A call held up without computing is stopped after eight times its limit on the wall clock. The message says which clock stopped the call, how much of each it used and where in your code it was.

After an interruption the shell loads your module again. After several in a short time it stops until a cool-down passes or you reload on purpose. The compositor keeps running.

What a library did not apply (a style property, or an output profile the compositor refuses) is written to the log as a warning, the first of each once per reload. Read the log with `gnoblinctl log --follow`.

## Spelling

| Member                 | Rust                       |
| ---------------------- | -------------------------- |
| Property               | `app_id()`                 |
| Method                 | `reload_config()`          |
| Event listener         | `on_title_changed` closure |
| Failure code           | `error_code()`             |
| Add a listener         | `add_listener(&listener)`  |
| Subscribe to one event | `on_bell(fn)?.keep()`      |

Every time is in milliseconds: durations, delays, timeouts and the clocks. The one exception is a drag event's `delta_time`, which is in seconds. Easings are the CSS names.

A call returns a `Result`. A subscription returns a `Listener` that stops listening when it is dropped; call `keep()` to hold it for as long as the shell runs.

## Versions

Every entry in the reference says which version of the API added it.

A shell built for ABI 1.0 keeps running when the libraries upgrade to a later 1.x. A shell built against a later minor than the core it finds still loads, and a member the older core lacks fails with `unsupported`, so a shell can degrade instead of failing at start.
