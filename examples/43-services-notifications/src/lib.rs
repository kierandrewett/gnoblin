//! Example 43: the plugin side of the notification daemon, from the services library (`libgnoblin-services`).
//!
//! The plugin serves notifications, so Gnoblin owns `org.freedesktop.Notifications` for the session, and logs what the library reads when it
//! starts and what it is told after: notifications that arrive, are sent again under their id, or close. It binds `Super+s` to serve
//! again, `Super+Return` to choose the first action of the newest notification, `Super+d` to dismiss it and `Super+r` to reply to it. It
//! uses the core and the services library and no std. Every line it logs starts with `notifications`.
//!
//! Build it with `cargo build -p gnoblin-example-services-notifications` and turn it on with a `services-notifications` block in
//! `config.kdl`; `examples/README.md` shows how.

use gnoblin::services::notifications::{Notification, Notifications, ServerOptions};
use gnoblin::services::prelude::*;

fn service(g: &Gnoblin) -> gnoblin::Result<Notifications> {
    Notifications::get(&g.objects()?.services()?)
}

/// `app:summary:keys` of `notification`, the keys of its actions joined with `+`.
fn describe(notification: &Notification) -> gnoblin::Result<String> {
    let keys: Vec<String> = notification.actions()?.into_iter().map(|action| action.key).collect();
    Ok(format!(
        "{}:{}:{}",
        notification.app_name()?,
        notification.summary()?,
        keys.join("+")
    ))
}

/// One line of what the notification service reads.
fn show_notifications(g: &Gnoblin, why: &str) -> gnoblin::Result<()> {
    let notifications = service(g)?;
    let mut open = Vec::new();
    for notification in notifications.open()? {
        open.push(describe(&notification)?);
    }
    g.log(&format!(
        "notifications {why}: available={} reason={} serving={} owner={} open={}",
        notifications.available()?,
        notifications.reason()?,
        notifications.serving()?,
        notifications.owner()?,
        open.join(","),
    ));
    Ok(())
}

/// Logs how `operation` settled.
fn settled(name: String, operation: gnoblin::Operation) -> gnoblin::Result<()> {
    operation.then({
        let name = name.clone();
        move |g| {
            g.log(&format!("notifications {name}: ok"));
            Ok(())
        }
    })?;
    operation.catch(move |g, error, code| {
        g.log(&format!("notifications {name}: {code} {error}"));
        Ok(())
    })?;
    Ok(())
}

/// Serves notifications, and tells the applications that the plugin draws actions and takes a reply.
fn serve(g: &Gnoblin) -> gnoblin::Result<()> {
    let options = ServerOptions {
        actions: Some(true),
        inline_reply: Some(true),
        ..ServerOptions::default()
    };
    settled("serve".to_owned(), service(g)?.serve_with(&options)?)
}

/// The notification that arrived last.
fn newest(g: &Gnoblin) -> gnoblin::Result<Option<Notification>> {
    Ok(service(g)?.open()?.pop())
}

/// Logs what `notification` tells from now on.
fn watch(notification: &Notification) -> gnoblin::Result<()> {
    notification
        .on_summary_changed(|g, summary| g.log(&format!("notifications summary: {summary}")))?
        .keep();
    Ok(())
}

/// Chooses the first action of the newest notification.
fn choose_action(g: &Gnoblin) -> gnoblin::Result<()> {
    let Some(notification) = newest(g)? else {
        return Ok(());
    };
    let Some(action) = notification.actions()?.into_iter().next() else {
        return Ok(());
    };
    let name = format!("invoke {} {}", notification.summary()?, action.key);
    settled(name, notification.invoke(&action.key)?)
}

/// Dismisses the newest notification.
fn dismiss(g: &Gnoblin) -> gnoblin::Result<()> {
    let Some(notification) = newest(g)? else {
        return Ok(());
    };
    let name = format!("dismiss {}", notification.summary()?);
    settled(name, notification.dismiss()?)
}

/// Replies "ok" to the newest notification.
fn reply(g: &Gnoblin) -> gnoblin::Result<()> {
    let Some(notification) = newest(g)? else {
        return Ok(());
    };
    let name = format!("reply {}", notification.summary()?);
    settled(name, notification.reply("ok")?)
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let context = Gnoblin::get(&objects)?.input()?.primary()?;
    context.bind_with(
        "Super+s",
        Some(|g: &Gnoblin, _| {
            serve(g)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+Return",
        Some(|g: &Gnoblin, _| {
            choose_action(g)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+d",
        Some(|g: &Gnoblin, _| {
            dismiss(g)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+r",
        Some(|g: &Gnoblin, _| {
            reply(g)?;
            Ok(true)
        }),
        None,
    )?;

    let notifications = service(g)?;
    notifications
        .on_available_changed(|g, available| {
            let _ = show_notifications(g, "changed");
            // The services role may start after the plugin: serve again when the agent appears.
            if available
                && !service(g)
                    .and_then(|notifications| notifications.serving())
                    .unwrap_or(true)
            {
                let _ = serve(g);
            }
        })?
        .keep();
    notifications
        .on_serving_changed(|g, _| {
            let _ = show_notifications(g, "changed");
        })?
        .keep();
    notifications
        .on_owner_changed(|g, _| {
            let _ = show_notifications(g, "changed");
        })?
        .keep();
    notifications
        .on_added(|g, notification| {
            let _ = watch(&notification);
            g.log(&format!(
                "notifications added: {}",
                describe(&notification).unwrap_or_default()
            ));
        })?
        .keep();
    notifications
        .on_replaced(|g, notification| {
            g.log(&format!(
                "notifications replaced: {}",
                describe(&notification).unwrap_or_default()
            ));
        })?
        .keep();
    notifications
        .on_closed(|g, notification, reason| {
            g.log(&format!(
                "notifications closed: {} {}",
                notification.summary().unwrap_or_default(),
                reason.as_str()
            ));
        })?
        .keep();
    for notification in notifications.open()? {
        watch(&notification)?;
    }
    show_notifications(g, "read")?;
    serve(g)
}
