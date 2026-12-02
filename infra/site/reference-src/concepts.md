# Concepts

The ideas the API reference assumes. Read this page once; every class page uses these words.

## Objects

The desktop is a tree of objects: windows, workspaces, outputs, seats, processes and the session. Each object has three kinds of member:

- **Properties** are values you read, and some you write.
- **Methods** are calls.
- **Events** are things the object tells you about.

`gnoblin` is the root every shell starts from, and the package that has the compositor's own objects: a shell is complete on them alone. `gnoblin/std` adds the desktop above them: workspaces, layouts, window policy, style and widgets. `gnoblin/services` adds what the system tells a shell, such as the battery.

A read returns a live object or a plain value. A write to a live object asks the compositor, and the next read shows the result. An object's `id` names it in errors, as in `Client#7`.

## Handles and generations

An object you hold is a handle to one of the compositor's. When the thing it stands for ends, such as a window that closed, a call on the handle fails with `not_found`.

Each run of your shell file is a generation. A reload starts a new one, and the old one ends: its listeners, bindings, timers, idle watches and holds are removed, so nothing runs twice. A handle left over from the old generation fails with `invalid_state`. Keep objects in the file's own variables and fetch them again when the file runs.

## Listeners

A listener hears the events of the object it is attached to. A listener is an object with one optional method for each event, and each method gets the object first and the event's own values after it.

- Every method is optional.
- Adding the same listener twice has no effect, and removing one that is not attached is ignored.
- A method that throws is reported, and the other listeners still run.
- To hear one event only, subscribe to it by name instead.

A shortcut is not a listener. A key chord is a binding that runs your function.

## Operations and timers

A call that finishes later returns an `Operation`. It settles once, as succeeded or failed with a code. Hear it with `then`, `catch` or its `settled` event.

`map` and `timeout` return a new operation that follows the first. `timeout` and `cancel` stop you waiting; they do not undo a request already sent.

A bad argument is not an operation failure: the call throws at once.

`gnoblin.timers.after(ms, fn)` runs `fn` once, from 0 milliseconds to a day from now, at the first frame after that time.

- A shell may have 1024 timers pending. The next call fails with `busy`.
- A reload cancels the timers of the old generation.
- A timer that throws is reported, and the next one still runs.

## Errors

A call that cannot be made fails with one of the [error codes](/reference/errors), the same set in every language.

- An operation that fails has an error text and a code.
- A call the library refuses throws `GnoblinError` in TypeScript, raises it in Python and returns `Err(Fail)` in Rust. It has a `code` and a `target`.
- A value of the wrong kind or out of range is a `TypeError` or a `RangeError`, the script's own mistake. It has no code.

A script branches on the code. TypeScript and Python check the class and read `code`. In Rust the `Fail` the call returns says what failed.

::: tabs

```typescript
import { GnoblinError } from "gnoblin";
import { Workspace, Workspaces } from "gnoblin/std";

try {
    Workspaces.get().add(new Workspace("main"));
} catch (error) {
    if (error instanceof GnoblinError && error.code === "already_exists") {
        gnoblin.spawn(["notify-send", "There is a workspace with that id already"]);
    }
}
```

```python
from gnoblin import GnoblinError
from gnoblin import Gnoblin
from gnoblin.std import Workspace, Workspaces

gnoblin = Gnoblin.get()

try:
    Workspaces.get().add(Workspace("main"))
except GnoblinError as error:
    if error.code == "already_exists":
        gnoblin.spawn(["notify-send", "There is a workspace with that id already"])
```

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

:::

A second workspace with the id `main` shows a notification instead of stopping the file.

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

`cancelled` comes from `Operation.cancel()`, `timed_out` from `Operation.timeout()` and from logind, and `config_rejected` from the configuration. A call on an object does not raise them.

An object that holds state of its own is in use while a call about it runs. What its callback may do depends on the call:

- A call that changes the state, such as setting `Workspace.layout`: the callback cannot call the object back. It gets `busy` and the call goes on.
- A call that only reads: the callback may read the object's properties and call its other members that only read. A layout's `findSplit` may read the `Workspace` that runs it.

### Member names in a refusal

A refusal names the member in the spelling of the language that made the call:

- TypeScript: `` `CompositorSettings.userShaders` must be a boolean, got text ``.
- Python: `` `CompositorSettings.user_shaders` must be a boolean, got text ``. A member that is a keyword reads `from_`.
- Rust: the schema's name, `compositor_settings.user_shaders`.

The target follows the same spelling: `Keyboard#1.repeatRate` in TypeScript, `Keyboard#1.repeat_rate` in Python and Rust.

A member that the std library adds to a core class names that class: `Gnoblin.requestTransition` in TypeScript and `Gnoblin.request_transition` in Python and Rust.

## Handler errors and time budgets

Your code runs on the shell's single thread, between frames. A listener, key handler, event handler or timer that throws is reported once per site, with the file, line and column of the throw. The handler stays attached and the next one runs.

A site is the place the handler threw, so a handler that fails on every event is reported on the first and not again.

A call that runs past its budget is interrupted:

- 1000 ms for a listener, handler or timer call.
- 5000 ms for each of the shell's own calls in a frame.
- 30000 ms for loading a config.

The budget counts the CPU time your code uses, so a busy machine does not fail a well-behaved handler. A call held up without computing is stopped after eight times its limit on the wall clock. The message says which clock stopped the call, how much of each it used and where in your code it was.

After an interruption the shell stages your config again from the files. After several in a short time it stops until a cool-down passes or you reload on purpose. The compositor keeps running.

A TypeScript shell also reports what a library did not apply, once per reload:

- `not applied: style.cornerRadius: ...` for a style.
- `not applied: OutputProfile "BOE/Panel/SN42" vrr ...` for an output profile.
- `outputs.profiles.<connector>.<key>: <reason>` when the compositor refuses a profile's request.

A shell in another language does not take these notices, so the core writes the first of each to its log as a warning. Read the log with `gnoblinctl log --follow`.

## Spelling in each language

The three languages spell one member three ways. A page of the reference follows the language picked at the top.

| Member                 | TypeScript              | Python                   | Rust                       |
| ---------------------- | ----------------------- | ------------------------ | -------------------------- |
| Property               | `appId`                 | `app_id`                 | `app_id()`                 |
| Method                 | `reloadConfig()`        | `reload_config()`        | `reload_config()`          |
| Event listener method  | `onTitleChanged`        | `on_title_changed`       | `on_title_changed` closure |
| Failure code           | `errorCode`             | `error_code`             | `error_code()`             |
| Add a listener         | `addListener(listener)` | `add_listener(listener)` | `add_listener(&listener)`  |
| Subscribe to one event | `on("bell", fn)`        | `on("bell", fn)`         | `on_bell(fn)?.keep()`      |

Every time is in milliseconds: durations, delays, timeouts and the clocks. The one exception is a drag event's `deltaTime`, which is in seconds. Easings are the CSS names.

In Rust, a call returns a `Result`. A subscription returns a `Listener` that stops listening when it is dropped; call `keep()` to hold it for as long as the shell runs.

## Versions

`gnoblin.version().api` is the API version of the build. Every entry in the reference says which version added it.

A shell built for ABI 1.0 keeps running when the libraries upgrade to a later 1.x. A shell built against a later minor than the core it finds still loads, and a member the older core lacks fails with `unsupported`, so a shell can degrade instead of failing at start.
