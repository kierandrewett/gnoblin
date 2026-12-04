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
//! | the workspaces `config.kdl` declares, in order, else `1` to `4`; each floating | `Workspace`, `FloatingLayout`   |
//! | a titlebar and edge and corner resize handles on every window    | `Decorations`                   |
//! | the window menu, with Always on top                              | `WindowMenus`                   |
//! | Alt+F7 moves and Alt+F8 resizes the focused window with the arrow keys; Return keeps it, Escape puts it back | `Repositioning` |
//! | the not-responding alert: Wait or Force quit                     | `NotRespondingAlerts`           |
//! | the answers to maximise, minimise, fullscreen, close, move, resize | `WindowState`                 |
//! | Super+drag moves a window, Super+right-drag resizes it           | `MoveBinding`, `ResizeBinding`  |
//! | three-finger swipes switch workspaces                            | `WorkspaceSlideBinding`         |
//! | the launcher on Super+space                                      | `Launcher`                      |
//! | Super+1 to 9 show a workspace; Super+Left and Right move focus between strip columns | `Workspaces`, `StripLayout` |
//! | the volume, microphone and media player keys                     | `spawn` of `wpctl`, `playerctl` |
//! | Super+Shift+H brings back the newest minimised window            | `Window` of the core            |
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
    Decorations, FloatingLayout, Launcher, MoveBinding, MoveBindingOptions, NotRespondingAlerts, Repositioning,
    ResizeBinding, ResizeBindingOptions, ShowOptions, StripLayout, Toast, WindowMenus, WindowState, Workspace,
    WorkspaceOptions, WorkspaceSlideBinding, WorkspaceSlideBindingOptions, Workspaces,
};

/// The workspaces the desktop makes when the configuration declares none, by id. The first is shown until another is selected.
const DEFAULT_WORKSPACES: [&str; 4] = ["1", "2", "3", "4"];

/// The key that brings a minimised window back.
const RESTORE_KEY: &str = "Super+Shift+H";

/// The keys that move and resize the focused window with the arrow keys.
const MOVE_KEY: &str = "Alt+F7";
const RESIZE_KEY: &str = "Alt+F8";

/// How far outside a window's edges its resize handles reach, in pixels.
const RESIZE_REACH: f64 = 6.0;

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

/// The desktop's workspaces as (id, name), in order: the ones `config.kdl` declares (`workspaces { workspace "main" { name "Main" } }`),
/// read from the seat's `workspaces` (one `id:name` item each), or `1` to `4` when it declares none. A declared workspace without a name
/// is named by its id.
fn workspace_list(g: &Gnoblin) -> gnoblin::Result<Vec<(String, String)>> {
    let seat = g.host().node(gnoblin::host::NodeId(g.input()?.primary()?.seat()?));
    let declared = match seat.get("workspaces") {
        Ok(gnoblin::host::Value::Texts(items)) => items,
        _ => Vec::new(),
    };
    if declared.is_empty() {
        return Ok(DEFAULT_WORKSPACES
            .iter()
            .map(|id| ((*id).to_owned(), format!("Workspace {id}")))
            .collect());
    }
    Ok(declared
        .into_iter()
        .map(|item| match item.split_once(':') {
            Some((id, name)) if !name.is_empty() => (id.to_owned(), name.to_owned()),
            Some((id, _)) => (id.to_owned(), id.to_owned()),
            None => (item.clone(), item),
        })
        .collect())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;

    // A handle releases its object when it is dropped, so what the desktop leaves in place (a layout, a workspace, a binding) is
    // forgotten: the object then lasts as long as the generation.
    let workspaces = Workspaces::get(&objects)?;
    for (id, name) in workspace_list(g)? {
        let floating = FloatingLayout::new(&objects)?;
        let options = WorkspaceOptions {
            name: Some(name),
            gaps: None,
            layout: Some(floating.as_layout()?),
        };
        let workspace = Workspace::new_with(&objects, &id, options)?;
        workspaces.add(&workspace)?;
        std::mem::forget(floating);
        std::mem::forget(workspace);
    }

    // Every frame gets the eight resize handles, reaching this far outside the window's edges.
    let decorations = Decorations::get(&objects)?;
    decorations.set_resize_handles(RESIZE_REACH)?;
    decorations.start()?;
    WindowMenus::get(&objects)?.start()?;
    // Alt+F7 and Alt+F8 below, and the window menu's Move and Resize: the arrow keys move or resize the window, Return keeps it, Escape
    // puts it back.
    Repositioning::get(&objects)?.start()?;
    NotRespondingAlerts::get(&objects)?.start()?;
    WindowState::get(&objects)?.start()?;

    let seat = g.input()?.primary()?;

    // Super+1 to Super+9 show the workspace at that position on the output under the pointer. One that another output shows stays there
    // and that output takes the keyboard, as in sway. A key past the last workspace does nothing.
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

    // Super+Shift+H brings back the newest window that is minimised and gives it the keyboard: the titlebar's minimise button and the
    // window menu hide a window, and with no taskbar this is the way back. Pressed again, it brings back the next one.
    seat.bind_with(
        RESTORE_KEY,
        Some(|g: &Gnoblin, _event| {
            let minimised = g
                .host()
                .windows()?
                .into_iter()
                .rev()
                .find(|window| window.is_minimised().unwrap_or(false));
            if let Some(window) = minimised {
                window.set_minimised(false)?;
                window.focus()?;
            }
            Ok(true)
        }),
        None,
    )?;

    // Alt+F7 moves the focused window with the arrow keys and Alt+F8 resizes it. A window the mode does not take (maximised,
    // fullscreen, tiled) is left alone.
    for (key, resize) in [(MOVE_KEY, false), (RESIZE_KEY, true)] {
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                if let Some(client) = g.clients()?.focused()? {
                    if resize {
                        client.resize_with_keys()?;
                    } else {
                        client.move_with_keys()?;
                    }
                }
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
