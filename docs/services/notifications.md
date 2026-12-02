# Notifications

Gnoblin is the notification daemon of your session, and your shell draws what it receives. When your shell asks, the
`Notifications` service claims `org.freedesktop.Notifications`, the bus name applications send their notifications to.

The service lists the open notifications and tells your shell when one arrives, is sent again or closes. It also carries
what the user does back to the application: choosing an action, dismissing a notification or typing a reply.

Gnoblin draws nothing itself. It stores notifications, expires them and routes them. The daemon lives in the services
role, not in your shell, so a reload of your shell never gives the name back and loses no notification.

Setup, the `available` and `reason` states and reloads are the same for every service; see the
[services library](/services/overview).

## Claim the bus and handle notifications

`Notifications.get()` gives the service. Nothing owns the name until your shell calls `serve`, so Mako or dunst keep it
while no shell serves. `serve` takes the options that say what your shell can draw, and an option you leave out is off.

This shell serves notifications with actions, logs each one as it arrives, and binds `Super+Return` to choose the first
action of the last one to arrive. A real shell draws a toast where this one logs:

::: tabs

```typescript
import { gnoblin } from "gnoblin";
import { Notifications } from "gnoblin/services/notifications";

const notifications = Notifications.get();

// `serve` claims the name. It fails when another daemon already has it, so say so instead of staying silent.
notifications
    .serve({ actions: true, bodyMarkup: true })
    .catch((error, code) => console.log(`not serving (${code}): ${error}`));

notifications.on("added", (notification) => console.log(`notification: ${notification.summary}`));

gnoblin.input.primary.bind("Super+Return", () => {
    // `open` lists the notifications that are still on screen, oldest first.
    const open = notifications.open;
    const newest = open[open.length - 1];
    const action = newest?.actions[0];
    if (newest && action) {
        // Choosing an action tells the application and, unless the notification is resident, closes it.
        newest.invoke(action.key).catch((error, code) => console.log(`${action.key}: ${code}: ${error}`));
    }
});
```

```python
from gnoblin import Gnoblin, gnoblin
from gnoblin.services.notifications import Notifications, ServerOptions

notifications = Notifications.get()

# `serve` claims the name. It fails when another daemon already has it, so say so instead of staying silent.
notifications.serve(ServerOptions(actions=True, body_markup=True)).catch(
    lambda error, code: gnoblin.log(f"not serving ({code}): {error}")
)

notifications.on("added", lambda notification: gnoblin.log(f"notification: {notification.summary}"))


def choose_action(event):
    # `open` lists the notifications that are still on screen, oldest first.
    open_notifications = notifications.open
    if open_notifications and open_notifications[-1].actions:
        newest = open_notifications[-1]
        key = newest.actions[0].key
        # Choosing an action tells the application and, unless the notification is resident, closes it.
        newest.invoke(key).catch(lambda error, code: gnoblin.log(f"{key}: {code}: {error}"))
    return True


Gnoblin.get().input.primary.bind("Super+Return", choose_action)
```

```rust
use gnoblin::services::notifications::{Notifications, ServerOptions};
use gnoblin::services::prelude::*;

fn choose_action(g: &Gnoblin) -> gnoblin::Result<()> {
    let notifications = Notifications::get(&g.objects()?.services()?)?;
    // `open` lists the notifications that are still on screen, oldest first.
    let Some(newest) = notifications.open()?.pop() else {
        return Ok(());
    };
    let Some(action) = newest.actions()?.into_iter().next() else {
        return Ok(());
    };
    let key = action.key;
    // Choosing an action tells the application and, unless the notification is resident, closes it.
    newest.invoke(&key)?.catch(move |g, error, code| {
        g.log(&format!("{key}: {code}: {error}"));
        Ok(())
    })?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let notifications = Notifications::get(&objects.services()?)?;

    // `serve` claims the name. It fails when another daemon already has it, so say so instead of staying silent.
    let options = ServerOptions {
        actions: Some(true),
        body_markup: Some(true),
        ..ServerOptions::default()
    };
    notifications.serve_with(&options)?.catch(|g, error, code| {
        g.log(&format!("not serving ({code}): {error}"));
        Ok(())
    })?;

    notifications
        .on_added(|g, notification| {
            if let Ok(summary) = notification.summary() {
                g.log(&format!("notification: {summary}"));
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

Calling `serve` again, for example from a shell that reloaded, only changes the capabilities. `stop` closes every open
notification and gives the name back.

## When `serve` fails

Gnoblin never takes the name from another daemon, so `serve` can fail:

- `busy`: Mako or dunst holds the name. `owner` names the holder, such as `mako (:1.42)`.
- `denied`: the configuration says `notifications.server = "off"`.
  [Desktop services](/guides/desktop-services#notifications) explains that setting.

The other codes are in the [Notifications reference](/reference/services/notifications).

## Changes to a notification

An application can send a notification again under its id. The object changes in place:

- Each property that differs tells its own change event, such as `summary_changed`.
- The notification and the service tell `replaced`.
- When it closes, both tell `closed` with the reason, and the object keeps reading its last values.

## Dismiss and reply

`dismiss` closes a notification as the user would, and `reply` sends the text a user typed. They fail with:

- `unsupported`: `reply` without `inline_reply` in the options of `serve`.
- `not_found`: `invoke`, `dismiss` or `reply` on a notification or action that is gone.
- `invalid_state`: Gnoblin does not hold the name.

## Lifecycle and limits

- A notification that asks for the server's default timeout stays 5 seconds, unless it is `critical`, which stays until
  it closes. The services role closes it as `expired` when the time is over, with or without a shell attached.
- A reload of your shell keeps the name, and the new generation reads `open` at once, including notifications that
  arrived while no shell was attached.
- A notification that expired while no shell was attached has already been told to the application that sent it.
- `invoke` sends no activation token, because a shell cannot mint one the compositor accepts. An application that needs
  one raises its window without it.

Every property, event and type is in the [Notifications reference](/reference/services/notifications).
