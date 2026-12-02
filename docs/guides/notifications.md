# Show notifications in your shell

Gnoblin is the notification daemon of your session, and your shell draws what it receives. The `Notifications` service of
the services library does three things:

- It claims `org.freedesktop.Notifications` when your shell asks, so applications send their notifications to Gnoblin.
- It lists the notifications that are open, and tells your shell when one arrives, is sent again or closes.
- It carries what the user does back to the application: choosing an action, dismissing a notification or typing a reply.

Gnoblin draws nothing itself. It stores notifications, expires them and routes them. The notification daemon lives in the
services role, not in your shell, so a reload of your shell never gives the name back and loses no notification.

## Before you start

The services library is a separate library, `libgnoblin-services.so.1`. It sits beside the std library and needs only
the core.

- A TypeScript or Python shell imports the service from `gnoblin/services/notifications` or
  `gnoblin.services.notifications`. Gnoblin opens the library on that first import, and the import fails with
  `gnoblin-services is not installed` when the library is missing.
- A Rust shell turns on the feature `services` of the `gnoblin` crate:
  `gnoblin = { version = "0.2", features = ["services"] }`.
- The services role must run on the session bus. It does in a Gnoblin session.
- To draw a toast as the example below does, the shell also uses std.

## Serve notifications

`Notifications.get()` gives the service. Nothing owns the name until your shell calls `serve`, so Mako or dunst keep it
while no shell serves. `serve` takes the options that say what your shell can draw. Applications are told those
capabilities, and an option you leave out is off:

::: tabs

```typescript
import { Notifications } from "gnoblin/services/notifications";

const notifications = Notifications.get();
const operation = notifications.serve({ actions: true, bodyMarkup: true });
operation.then(() => console.log("serving notifications"));
operation.catch((error, code) => console.log(`not serving (${code}): ${error}`));
```

```python
from gnoblin import gnoblin
from gnoblin.services.notifications import Notifications, ServerOptions

notifications = Notifications.get()
operation = notifications.serve(ServerOptions(actions=True, body_markup=True))
operation.then(lambda: gnoblin.log("serving notifications"))
operation.catch(lambda error, code: gnoblin.log(f"not serving ({code}): {error}"))
```

```rust
use gnoblin::services::notifications::{Notifications, ServerOptions};
use gnoblin::services::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let notifications = Notifications::get(&g.objects()?.services()?)?;
    let options = ServerOptions {
        actions: Some(true),
        body_markup: Some(true),
        ..ServerOptions::default()
    };
    let operation = notifications.serve_with(&options)?;
    operation.then(|g| {
        g.log("serving notifications");
        Ok(())
    })?;
    operation.catch(|g, error, code| {
        g.log(&format!("not serving ({code}): {error}"));
        Ok(())
    })?;
    Ok(())
}
```

:::

Calling `serve` again, for example from a shell that reloaded, only changes the capabilities. `stop` closes every open
notification and gives the name back.

### When `serve` fails

Gnoblin never takes the name from another daemon. `serve` returns an `operation` that fails with one of these codes:

| Outcome                       | When                                                                                           |
| ----------------------------- | ---------------------------------------------------------------------------------------------- |
| fails with `busy`             | Another daemon holds the name. The words and `owner` name it, such as `mako (:1.42)`.          |
| fails with `denied`           | The configuration says `notifications.server = "off"`, or the caller is in a sandbox.          |
| fails with `invalid_argument` | The agent does not know a capability.                                                          |
| fails with `unavailable`      | The services role's notification agent is not on the session bus.                              |
| fails with `timed_out`        | The agent did not answer within three seconds.                                                 |
| fails with `cancelled`        | Your shell reloaded before it settled.                                                         |

To let Gnoblin claim the name when the services role starts, or never, see
[the `notifications.server` setting](/guides/desktop-services#notifications).

## Show a toast with the actions

`added` tells each notification as it arrives. This shell draws a toast with the summary and the labels of the
actions, and binds `Super+Return` to choose the first action of the newest notification. Choosing an action tells the
application and, unless the notification is `resident`, closes it:

::: tabs

```typescript
import { gnoblin } from "gnoblin";
import { Toast } from "gnoblin/std";
import { Notification, Notifications } from "gnoblin/services/notifications";

const notifications = Notifications.get();
notifications.serve({ actions: true });

const text = (notification: Notification) => {
    const labels = notification.actions.map((action) => action.label);
    return labels.length > 0 ? `${notification.summary} [${labels.join(" | ")}]` : notification.summary;
};

notifications.on("added", (notification) => {
    // Fades in for 100 ms, stays for 4 seconds and fades out for 300 ms.
    Toast.show(text(notification), 100, 4000, 300);
});

gnoblin.input.primary.bind("Super+Return", () => {
    const open = notifications.open;
    const newest = open[open.length - 1];
    const action = newest?.actions[0];
    if (newest && action) {
        newest.invoke(action.key).catch((error, code) => console.log(`${action.key}: ${code}: ${error}`));
    }
});
```

```python
from gnoblin import Gnoblin, gnoblin
from gnoblin.services.notifications import Notifications, ServerOptions
from gnoblin.std import Toast

notifications = Notifications.get()
notifications.serve(ServerOptions(actions=True))


def text(notification):
    labels = [action.label for action in notification.actions]
    return f"{notification.summary} [{' | '.join(labels)}]" if labels else notification.summary


def show(notification):
    # Fades in for 100 ms, stays for 4 seconds and fades out for 300 ms.
    Toast.show(text(notification), 100.0, 4000.0, 300.0)


def choose_action(event):
    open_notifications = notifications.open
    if open_notifications and open_notifications[-1].actions:
        newest = open_notifications[-1]
        key = newest.actions[0].key
        newest.invoke(key).catch(lambda error, code: gnoblin.log(f"{key}: {code}: {error}"))
    return True


notifications.on("added", show)
Gnoblin.get().input.primary.bind("Super+Return", choose_action)
```

```rust
use gnoblin::services::notifications::{Notification, Notifications, ServerOptions};
use gnoblin::services::prelude::*;
use gnoblin::std::Toast;

fn text(notification: &Notification) -> gnoblin::Result<String> {
    let labels: Vec<String> = notification.actions()?.into_iter().map(|action| action.label).collect();
    let summary = notification.summary()?;
    Ok(if labels.is_empty() {
        summary
    } else {
        format!("{summary} [{}]", labels.join(" | "))
    })
}

fn choose_action(g: &Gnoblin) -> gnoblin::Result<()> {
    let notifications = Notifications::get(&g.objects()?.services()?)?;
    let Some(newest) = notifications.open()?.pop() else {
        return Ok(());
    };
    let Some(action) = newest.actions()?.into_iter().next() else {
        return Ok(());
    };
    let key = action.key;
    newest.invoke(&key)?.catch(move |g, error, code| {
        g.log(&format!("{key}: {code}: {error}"));
        Ok(())
    })?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let std_objects = objects.std()?;
    let notifications = Notifications::get(&objects.services()?)?;
    notifications.serve_with(&ServerOptions {
        actions: Some(true),
        ..ServerOptions::default()
    })?;
    notifications
        .on_added(move |g, notification| {
            // The toast reads this clock in milliseconds, so its fade follows the shell's own time.
            let started = std::time::Instant::now();
            let clock = move |_: &Gnoblin| Ok(started.elapsed().as_secs_f64() * 1000.0);
            let shown = text(&notification).and_then(|text| {
                Toast::show_with(&std_objects, &text, Some(100.0), Some(4000.0), Some(300.0), Some(clock))
                    .map(drop)
                    .map_err(Into::into)
            });
            if let Err(error) = shown {
                g.log(&format!("the toast failed: {error}"));
            }
        })?
        .keep();
    let context = Gnoblin::get(&objects)?.input()?.primary()?;
    context.bind_with(
        "Super+Return",
        Some(|g: &Gnoblin, _| {
            choose_action(g)?;
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
```

:::

The same notification is the same object for as long as your shell runs. When an application sends it again under its
id, the object changes in place: each property that differs tells its own change event (`summaryChanged` in TypeScript,
`summary_changed` in Python, `on_summary_changed` in Rust), and the notification and the service tell `replaced`. When it
closes, both tell `closed` with the reason, and the object keeps reading its last values.

## Dismiss and reply

`dismiss` closes a notification as the user would, and `reply` sends the text a user typed. Both return an `operation`.
`reply` needs `inline_reply` in the options of `serve`, and fails with `unsupported` without it. An `invoke`, `dismiss` or
`reply` fails with `not_found` when the notification or the action is gone, with `invalid_state` while Gnoblin does not
hold the name, and with `denied` when the caller is in a sandbox.

## What the service reads

| Property    | Value                                                                                          |
| ----------- | ---------------------------------------------------------------------------------------------- |
| `available` | `true` while the services role's notification agent answers.                                   |
| `reason`    | Why `available` is `false`: `starting`, `not-running`, `no-bus: ...` or `unsupported`.         |
| `serving`   | `true` while Gnoblin owns `org.freedesktop.Notifications` for the session.                     |
| `owner`     | Who holds the name when it is not Gnoblin, or empty.                                           |
| `open`      | The notifications that are open, oldest first, including ones that arrived before your shell.  |

The service tells `added`, `replaced` and `closed`. A notification reads:

| Property                                    | Value                                                                              |
| ------------------------------------------- | ---------------------------------------------------------------------------------- |
| `id`                                        | The number the application is told.                                                |
| `app_name`, `app_icon`, `desktop_entry`     | Who sent it, and what finds its icon. Empty when the application gave none.        |
| `summary`, `body`                           | The text. The body may carry markup when your shell served `body_markup`.          |
| `urgency`                                   | `low`, `normal` or `critical`.                                                     |
| `actions`                                   | The buttons the application asked for, each with a `key` and a `label`.            |
| `expire_ms`                                 | -1 for the server's default, 0 for ever, or milliseconds.                          |
| `resident`, `transient`                     | The hints of the same names.                                                       |
| `hints`                                     | The names of the hints the application sent.                                       |
| `has_image`                                 | Whether `image()` has something. It returns a PNG, or the bytes of an image file.  |

In TypeScript the names are `appName`, `appIcon`, `desktopEntry`, `expireMs` and `hasImage`.

### The default timeout

A notification that asks for the server's default (`expire_ms` of -1) stays 5 seconds, unless it is `critical`, which stays
until it closes. The services role closes it as `expired` when the time is over, whether your shell is attached or not.

## Reloads and notifications that arrive in between

The notifications belong to the services role. A reload of your shell keeps the name, and the new generation reads `open`
at once. A notification that arrives while no shell is attached is listed to the next one, and one that expires
meanwhile has expired on time and was told to the application that sent it.

### Activation tokens

An action that opens a window would let the application take focus with an activation token. A shell cannot mint a token
the compositor accepts, so `invoke` sends none, and applications that need one raise their window without it.

Every property, event and type of the service is in the [Notifications reference](/reference/services/notifications).
