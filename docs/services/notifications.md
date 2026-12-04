# Notifications

Gnoblin can be the notification daemon of your session, with a [shell module](/starting-gnoblin#run-your-own-shell-module)
drawing what it receives. When the module asks, the `Notifications` service claims `org.freedesktop.Notifications`, the bus
name applications send their notifications to.

The service lists the open notifications and tells the module when one arrives, is sent again or closes. It also carries
what the user does back to the application: choosing an action, dismissing a notification or typing a reply.

Gnoblin draws nothing itself. It stores notifications, expires them and routes them. The daemon lives in the services
role, not in the module, so a reload of the module never gives the name back and loses no notification. The built-in
desktop draws no notifications: under it, run a daemon that draws, such as Mako or dunst, and leave `server` at `auto`.

Setup, the `available` and `reason` states and reloads are the same for every service; see the
[services library](/services/overview).

## Choose who owns the name

The `notifications` section of [config.kdl](/guides/configuration-files) says when Gnoblin claims the name. The services
role reads it when it starts, so a change applies at the next login:

```kdl
// ~/.config/gnoblin/config.kdl
notifications {
    server "auto"
}
```

| `server` | When Gnoblin claims `org.freedesktop.Notifications`                                                    |
| -------- | ------------------------------------------------------------------------------------------------------ |
| `auto`   | The default. When a shell module calls `serve`, and not before, so Mako or dunst keep it until then.   |
| `on`     | When the services role starts. Notifications that arrive before a module serves are kept for it.       |
| `off`    | Never. A module's `serve` fails with `denied`, and another daemon keeps the name.                      |

## Claim the bus and handle notifications

`Notifications::get` gives the service. With `server "auto"`, nothing owns the name until the module calls `serve`, so
Mako or dunst keep it while no module serves. `serve_with` takes the options that say what the module can draw, and an
option you leave out is off.

This module serves notifications with actions, logs each one as it arrives, and binds `Super+Return` to choose the first
action of the last one to arrive. A real module draws a toast where this one logs:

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

Calling `serve` again, for example from a module that reloaded, only changes the capabilities. `stop` closes every open
notification and gives the name back.

## When `serve` fails

Gnoblin never takes the name from another daemon, so `serve` can fail:

- `busy`: Mako or dunst holds the name. `owner` names the holder, such as `mako (:1.42)`.
- `denied`: `config.kdl` sets `server "off"` in the `notifications` section; see [Choose who owns the name](#choose-who-owns-the-name).

The other codes are in the [Notifications reference](/reference/services/notifications).

## Changes to a notification

An application can send a notification again under its id. The object changes in place:

- Each property that differs tells its own change event, such as `on_summary_changed`.
- The notification and the service tell `replaced`.
- When it closes, both tell `closed` with the reason, and the object keeps reading its last values.

## Dismiss and reply

`dismiss` closes a notification as the user would, and `reply` sends the text a user typed. They fail with:

- `unsupported`: `reply` without `inline_reply` in the options of `serve`.
- `not_found`: `invoke`, `dismiss` or `reply` on a notification or action that is gone.
- `invalid_state`: Gnoblin does not hold the name.

## Lifecycle and limits

- A notification that asks for the server's default timeout stays 5 seconds, unless it is `critical`, which stays until
  it closes. The services role closes it as `expired` when the time is over, with or without a module attached.
- A reload of the module keeps the name, and the new generation reads `open` at once, including notifications that
  arrived while no module was attached.
- A notification that expired while no module was attached has already been told to the application that sent it.
- `invoke` sends no activation token, because a module cannot mint one the compositor accepts. An application that needs
  one raises its window without it.

Every property, event and type is in the [Notifications reference](/reference/services/notifications).
