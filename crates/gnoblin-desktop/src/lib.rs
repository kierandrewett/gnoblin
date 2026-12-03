//! The built-in default desktop: what `gnoblin` runs when no shell is named.
//!
//! The guardian looks for a shell on the command line, in `GNOBLIN_SHELL`, in `$XDG_CONFIG_HOME/gnoblin/shell.so` and in the
//! `gnoblin/shells/` data directories. When none of them has one, it runs this module, installed beside the core library
//! (`<libdir>/gnoblin/libgnoblin-desktop.so`), in the compositor's process. A shell the user names replaces it whole.
//!
//! It starts std's Rust pieces and binds their keys, and holds no policy of its own:
//!
//! | part of the desktop                                              | std piece                       |
//! | ---------------------------------------------------------------- | ------------------------------- |
//! | four floating workspaces, `1` to `4`                             | `Workspace`, `FloatingLayout`   |
//! | a titlebar on every window                                       | `Decorations`                   |
//! | the window menu, with Always on top                              | `WindowMenus`                   |
//! | the not-responding alert: Wait or Force quit                     | `NotRespondingAlerts`           |
//! | the answers to maximise, minimise, fullscreen, close, move, resize | `WindowState`                 |
//! | Super+drag moves a window, Super+right-drag resizes it           | `MoveBinding`, `ResizeBinding`  |
//! | three-finger swipes switch workspaces                            | `WorkspaceSlideBinding`         |
//! | the launcher on Super+space                                      | `Launcher`                      |
//! | Super+1 to 9 show a workspace; Super+Left and Right move focus between strip columns | `Workspaces`, `StripLayout` |
//! | the volume, microphone and media player keys                     | `spawn` of `wpctl`, `playerctl` |
//! | application notifications (`org.freedesktop.Notifications`), each shown in a toast | `Notifications.serve`, `Toast` |
//!
//! The focus policy is std's own and starts with std; the lock screen is the compositor's card.
//!
//! Phase 2 of the plugin design splits this module into the bundled starter plugins (`workspaces`, `window-state`, `decorations`,
//! `window-menu`, `alerts`, `launcher`, `pointer-drags`, `workspace-slide`) and moves its key bindings into the default
//! `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::services::notifications::{Notifications, ServerOptions};
use gnoblin::services::prelude::ObjectsServicesExt as _;
use gnoblin::std::prelude::*;
use gnoblin::std::{
    Decorations, FloatingLayout, Launcher, MoveBinding, MoveBindingOptions, NotRespondingAlerts, ResizeBinding,
    ResizeBindingOptions, ShowOptions, StripLayout, Toast, WindowMenus, WindowState, Workspace, WorkspaceOptions,
    WorkspaceSlideBinding, WorkspaceSlideBindingOptions, Workspaces,
};

/// The workspaces the desktop starts with, by id. The first is shown until another is selected.
const WORKSPACES: [&str; 4] = ["1", "2", "3", "4"];

/// How long showing another workspace slides, in milliseconds.
const SHOW_MS: f64 = 250.0;

/// Each media key and the one command it runs.
const MEDIA_KEYS: [(&str, &[&str]); 7] = [
    (
        "XF86AudioRaiseVolume",
        &["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%+"],
    ),
    (
        "XF86AudioLowerVolume",
        &["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"],
    ),
    (
        "XF86AudioMute",
        &["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
    ),
    (
        "XF86AudioMicMute",
        &["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"],
    ),
    ("XF86AudioPlay", &["playerctl", "play-pause"]),
    ("XF86AudioNext", &["playerctl", "next"]),
    ("XF86AudioPrev", &["playerctl", "previous"]),
];

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;

    // A handle releases its object when it is dropped, so what the desktop leaves in place (a layout, a workspace, a binding) is
    // forgotten: the object then lasts as long as the generation.
    let workspaces = Workspaces::get(&objects)?;
    for id in WORKSPACES {
        let floating = FloatingLayout::new(&objects)?;
        let options = WorkspaceOptions {
            name: Some(format!("Workspace {id}")),
            gaps: None,
            layout: Some(floating.as_layout()?),
        };
        let workspace = Workspace::new_with(&objects, id, options)?;
        workspaces.add(&workspace)?;
        std::mem::forget(floating);
        std::mem::forget(workspace);
    }

    Decorations::get(&objects)?.start()?;
    WindowMenus::get(&objects)?.start()?;
    NotRespondingAlerts::get(&objects)?.start()?;
    WindowState::get(&objects)?.start()?;

    let seat = g.input()?.primary()?;

    // Super+1 to Super+9 show the workspace at that position. A key past the last workspace does nothing.
    for position in 1..=9_usize {
        let library = objects.clone();
        seat.bind_with(
            &format!("Super+{position}"),
            Some(move |_: &Gnoblin, _event| {
                if let Some(target) = Workspaces::get(&library)?.list()?.get(position - 1) {
                    target.show_with(&ShowOptions {
                        duration: SHOW_MS,
                        progress: 0.0,
                        output: None,
                    })?;
                }
                Ok(true)
            }),
            None,
        )?;
    }

    // Super+Left and Super+Right move focus between strip columns on the display under the pointer; on another layout they do
    // nothing.
    for (key, right) in [("Super+Left", false), ("Super+Right", true)] {
        let library = objects.clone();
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                let layout = g
                    .input()?
                    .primary()?
                    .active_display()?
                    .and_then(|display| display.viewport().ok().flatten())
                    .and_then(|viewport| viewport.content().ok().flatten())
                    .and_then(|content| content.layout().ok().flatten());
                let Some(layout) = layout else {
                    return Ok(true);
                };
                if let Some(strip) = StripLayout::downcast(&library, &layout)? {
                    if right {
                        strip.focus_right()?;
                    } else {
                        strip.focus_left()?;
                    }
                }
                Ok(true)
            }),
            None,
        )?;
    }

    let slide = WorkspaceSlideBinding::new_with(
        &objects,
        WorkspaceSlideBindingOptions {
            priority: None,
            trigger: Some("Swipe3".to_owned()),
            travel: None,
            commit: None,
            duration: None,
        },
    )?;
    slide.install()?;
    std::mem::forget(slide);

    let moving = MoveBinding::new_with(
        &objects,
        MoveBindingOptions {
            priority: None,
            trigger: None,
            snap: None,
            snap_margin: None,
        },
    )?;
    moving.install()?;
    std::mem::forget(moving);
    let resizing = ResizeBinding::new_with(
        &objects,
        ResizeBindingOptions {
            priority: None,
            trigger: None,
            grip: None,
        },
    )?;
    resizing.install()?;
    std::mem::forget(resizing);

    for (key, command) in MEDIA_KEYS {
        let command: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                g.spawn(&command)?;
                Ok(true)
            }),
            None,
        )?;
    }

    // Return in the launcher starts what was typed.
    let library = objects.clone();
    seat.bind_with(
        "Super+space",
        Some(move |_: &Gnoblin, _event| {
            Launcher::open_with(
                &library,
                Some(|g: &Gnoblin, command: String| {
                    let _ = g.spawn([command]);
                    Ok(())
                }),
            )?;
            Ok(true)
        }),
        None,
    )?;

    serve_notifications(g, &objects)?;

    Ok(())
}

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

/// Serves `org.freedesktop.Notifications` (with `notifications.server "auto"`, the default, nothing else does) and shows each
/// notification that comes in a toast. A refusal, such as another daemon already holding the name, is logged and leaves the
/// desktop running.
fn serve_notifications(g: &Gnoblin, objects: &gnoblin::std::Objects) -> gnoblin::Result<()> {
    let notifications = Notifications::get(&g.objects()?.services()?)?;
    let library = objects.clone();
    notifications
        .on_added(move |g, notification| {
            let text = toast_text(
                &notification.app_name().unwrap_or_default(),
                &notification.summary().unwrap_or_default(),
                &notification.body().unwrap_or_default(),
            );
            if let Err(error) = Toast::show(&library, &text) {
                g.log(&format!("desktop: the notification's toast failed: {error}"));
            }
        })?
        .keep();
    notifications
        .serve_with(&ServerOptions::default())?
        .catch(|g, error, code| {
            g.log(&format!("desktop: not serving notifications ({code}): {error}"));
            Ok(())
        })?;
    Ok(())
}
