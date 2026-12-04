//! Bundled plugin `notification-toasts`: serves `org.freedesktop.Notifications` (with `notifications.server "auto"`, the default,
//! nothing else does) and shows each notification that comes in a toast.
//!
//! A refusal, such as another daemon already holding the name, is logged and leaves the plugin running. Turn it off with
//! `notification-toasts false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::services::notifications::{Notifications, ServerOptions};
use gnoblin::services::prelude::ObjectsServicesExt as _;
use gnoblin::std::Toast;
use gnoblin::std::prelude::*;

/// The text of the toast that shows a notification: who sent it, its summary and, when it has one, its body.
fn toast_text(app: &str, summary: &str, body: &str) -> String {
    let head = if app.is_empty() {
        summary.to_owned()
    } else {
        format!("{app}: {summary}")
    };
    if body.is_empty() {
        head
    } else {
        format!("{head} — {body}")
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let library = g.objects()?.std()?;
    let notifications = Notifications::get(&g.objects()?.services()?)?;
    notifications
        .on_added(move |g, notification| {
            let text = toast_text(
                &notification.app_name().unwrap_or_default(),
                &notification.summary().unwrap_or_default(),
                &notification.body().unwrap_or_default(),
            );
            if let Err(error) = Toast::show(&library, &text) {
                g.log(&format!(
                    "notification-toasts: the notification's toast failed: {error}"
                ));
            }
        })?
        .keep();
    notifications
        .serve_with(&ServerOptions::default())?
        .catch(|g, error, code| {
            g.log(&format!(
                "notification-toasts: not serving notifications ({code}): {error}"
            ));
            Ok(())
        })?;
    Ok(())
}
