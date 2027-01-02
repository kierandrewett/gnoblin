//! Bundled plugin `window-switcher`: Alt+Tab shows the windows in the order they last had the keyboard, each as a live thumbnail
//! with its title, and letting go of Alt focuses and raises the chosen one.
//!
//! - Alt+Tab opens the switcher on the output under the pointer with the window used before this one chosen; each Tab more moves
//!   on, Alt+Shift+Tab (or Left and Right) moves back. Letting go of Alt, or Return, focuses and raises the chosen window,
//!   showing its workspace and bringing it back if it was minimised. Escape closes the switcher and changes nothing. A quick
//!   Alt+Tab, let go before the switcher could be drawn, switches to the previous window straight away.
//! - Its block of `config.kdl` sets the chord (`binding`, and `reverse-binding` when Shift is not the way back), the windows it
//!   cycles through (`scope`: `workspace`, the active workspace's, or `all`) and the width of a thumbnail (`thumbnail-size`).
//!
//! Gnoblin draws no UI: the plugin renders its panel with iced (the tiny-skia renderer, on the CPU) into a `buffer` node, in the
//! session's accent and with a 12 pixel radius. Each thumbnail is a `view` node of the window, which the compositor draws live, and
//! shows a window on another workspace too.
//!
//! To learn from: an input filter on the compositor thread that tells the plugin when a modifier is let go, views of windows laid
//! over a picture of the plugin's own, and the focus history.
//!
//! Turn it off with `window-switcher false` in `config.kdl`.

mod config;
mod keys;
mod layout;
mod look;
mod picture;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ShowOptions, WindowState, Workspaces};
use gnoblin::tree::{Node, NodeId};
use gnoblin::{Client, FocusFilter, Gnoblin, Host, LogLevel};
use iced_core::alignment::Horizontal;
use iced_core::text::Wrapping;
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{Column, Row, Space, column, container, text};

use config::{Scope, Settings};
use keys::{Action, Keys};
use layout::{Arrangement, GAP, INSET, PAD, Rect};
use look::RADIUS;
use picture::Painter;

/// How long showing the chosen window's workspace slides, in milliseconds.
const SHOW_MS: f64 = 250.0;

/// The most characters of a title a slot shows.
const TITLE_CHARS: usize = 40;

/// One window in the switcher.
struct Entry {
    client: Client,
    title: String,
    /// The node holding its thumbnail: a node scaled to the thumbnail's size, with a `view` of the window under it.
    thumbnail: Option<Node>,
}

/// The switcher while it is open.
struct Open {
    panel: Node,
    entries: Vec<Entry>,
    chosen: usize,
    laid: Arrangement,
    accent: Color,
}

/// What the plugin keeps.
struct Switcher {
    g: Gnoblin,
    settings: Settings,
    keys: Arc<Keys>,
    painter: Painter,
    open: Option<Open>,
}

type Shared = Rc<RefCell<Switcher>>;

thread_local! {
    /// The switcher of this generation, for the actions the input filter posts from the compositor thread.
    static SWITCHER: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (settings, problems) = config::read(&g.config()?);
    for problem in &problems {
        g.report_config(problem);
    }
    let host = g.host();
    let keys = Keys::new(&settings.binding.modifiers);
    let shared: Shared = Rc::new(RefCell::new(Switcher {
        g: g.clone(),
        settings: settings.clone(),
        keys: Arc::clone(&keys),
        painter: Painter::new(),
        open: None,
    }));
    SWITCHER.with(|switcher| *switcher.borrow_mut() = Some(Rc::clone(&shared)));

    let poster = host.poster();
    host.input_filter(0, move |event, _| {
        let (verdict, action) = keys.filter(event);
        if let Some(action) = action {
            // Dropped unrun when the generation retires first, which closes the switcher anyway.
            let _ = poster.post(move |host| act(host, action));
        }
        verdict
    })?;

    let chords = std::iter::once((settings.binding.text.clone(), 1))
        .chain(settings.reverse.iter().map(|chord| (chord.text.clone(), -1)));
    let seat = g.input()?.primary()?;
    for (chord, delta) in chords {
        let shared = Rc::clone(&shared);
        let bound = seat.bind_with(
            &chord,
            Some(move |g: &Gnoblin, _event| {
                let host = g.host();
                if let Err(error) = pressed(&shared, host, delta) {
                    host.log_at(LogLevel::Warn, &format!("window-switcher: {error}"));
                }
                Ok(true)
            }),
            None,
        );
        if let Err(error) = bound {
            host.log_at(
                LogLevel::Warn,
                &format!("window-switcher: `{chord}` cannot be bound: {error}"),
            );
        }
    }
    g.log(&format!(
        "window-switcher: {} cycles the {} windows",
        settings.binding.text,
        match settings.scope {
            Scope::Workspace => "active workspace's",
            Scope::All => "session's",
        }
    ));
    Ok(())
}

/// Runs what the input filter asked for, on the plugin thread.
fn act(host: &Host, action: Action) {
    let Some(shared) = SWITCHER.with(|switcher| switcher.borrow().clone()) else {
        return;
    };
    let done = match action {
        Action::Commit => commit(&shared),
        Action::Cancel => {
            close(&shared);
            Ok(())
        }
        Action::Step(delta) => choose(&shared, delta),
    };
    if let Err(error) = done {
        host.log_at(LogLevel::Warn, &format!("window-switcher: {error}"));
    }
}

/// The chord went down (or repeats): open the switcher, or move the choice by `delta`.
fn pressed(shared: &Shared, host: &Host, delta: i32) -> gnoblin::Result<()> {
    if shared.borrow().open.is_some() {
        return choose(shared, delta);
    }
    let (g, scope, keys) = {
        let switcher = shared.borrow();
        (switcher.g.clone(), switcher.settings.scope, Arc::clone(&switcher.keys))
    };
    let clients = windows(&g, scope)?;
    host.log_at(
        LogLevel::Debug,
        &format!(
            "window-switcher: {} windows, the chord held: {}",
            clients.len(),
            keys.still_held()
        ),
    );
    if clients.is_empty() {
        return Ok(());
    }
    let first = first_choice(&clients, delta);
    if !keys.still_held() {
        // Alt went up before the plugin heard the chord: switch now, without drawing.
        return switch_to(&g, &clients[first]);
    }
    show(shared, host, clients, first)?;
    if !keys.open() {
        return commit(shared);
    }
    Ok(())
}

/// The window chosen first: the one after the focused window (the window used before it) going forward, the last going back.
fn first_choice(clients: &[Client], delta: i32) -> usize {
    let focused_first = clients.first().is_some_and(|client| client.focused().unwrap_or(false));
    match (delta < 0, focused_first) {
        (true, _) => clients.len() - 1,
        (false, true) => keys::step(0, clients.len(), 1),
        (false, false) => 0,
    }
}

/// The windows to cycle through, most recently focused first; windows that never had the keyboard follow in the order they opened.
fn windows(g: &Gnoblin, scope: Scope) -> gnoblin::Result<Vec<Client>> {
    let workspace = match scope {
        Scope::All => None,
        Scope::Workspace => active_workspace(g)?,
    };
    let history = g.focus()?.history_with(&FocusFilter {
        workspace_id: workspace.clone(),
        monitor_id: None,
        limit: Some(256),
    })?;
    let mut ids: Vec<String> = history.iter().filter_map(|client| client.id().ok()).collect();
    let mut clients: Vec<Client> = history;
    for client in g.clients()?.to_list()? {
        let Ok(id) = client.id() else {
            continue;
        };
        if ids.contains(&id) || !client.alive().unwrap_or(false) {
            continue;
        }
        let on = match &workspace {
            None => true,
            Some(wanted) => client
                .workspace()
                .ok()
                .flatten()
                .and_then(|workspace| workspace.id().ok())
                .is_some_and(|id| &id == wanted),
        };
        if on {
            ids.push(id);
            clients.push(client);
        }
    }
    clients.retain(|client| client.alive().unwrap_or(false));
    Ok(clients)
}

/// The id of the workspace the switcher cycles: the focused window's, else the active one.
fn active_workspace(g: &Gnoblin) -> gnoblin::Result<Option<String>> {
    if let Some(focused) = g.clients()?.focused()?
        && let Some(workspace) = focused.workspace()?
    {
        return Ok(Some(workspace.id()?));
    }
    let objects = g.objects()?.std()?;
    for workspace in Workspaces::get(&objects)?.list()? {
        if workspace.active()? {
            return Ok(Some(workspace.id()?));
        }
    }
    Ok(None)
}

/// The tree's seat.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// The output under the pointer, or the first one.
fn output_rect(host: &Host) -> Rect {
    let pointer = seat(host).and_then(|seat| Some((seat.get_f64("pointer_x").ok()?, seat.get_f64("pointer_y").ok()?)));
    let rects: Vec<Rect> = host
        .outputs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|output| {
            Some(Rect::new(
                output.get_f64("x").ok()?,
                output.get_f64("y").ok()?,
                output.get_f64("width").ok()?,
                output.get_f64("height").ok()?,
            ))
        })
        .collect();
    pointer
        .and_then(|(x, y)| {
            rects
                .iter()
                .find(|rect| x >= rect.x && y >= rect.y && x < rect.x + rect.width && y < rect.y + rect.height)
                .copied()
        })
        .or_else(|| rects.first().copied())
        .unwrap_or(Rect::new(0.0, 0.0, 1280.0, 800.0))
}

/// A title cut to what a slot shows.
fn short(title: &str) -> String {
    if title.chars().count() <= TITLE_CHARS {
        return title.to_owned();
    }
    let mut cut: String = title.chars().take(TITLE_CHARS - 1).collect();
    cut.push('\u{2026}');
    cut
}

/// Opens the panel over `clients` with `chosen` chosen.
fn show(shared: &Shared, host: &Host, clients: Vec<Client>, chosen: usize) -> gnoblin::Result<()> {
    let (g, thumbnail) = {
        let switcher = shared.borrow();
        (switcher.g.clone(), switcher.settings.thumbnail)
    };
    let sizes: Vec<(f64, f64)> = clients
        .iter()
        .map(|client| (client.width().unwrap_or(0.0), client.height().unwrap_or(0.0)))
        .collect();
    let laid = layout::arrange(&sizes, thumbnail, output_rect(host));
    let accent = look::accent(&g.appearance()?.accent().unwrap_or_default());
    let panel = host.create_node("buffer")?;
    panel.set("name", "window-switcher")?;
    panel.set("label", "window switcher")?;
    panel.set("x", laid.panel.x)?;
    panel.set("y", laid.panel.y)?;
    panel.set("width", laid.panel.width)?;
    panel.set("height", laid.panel.height)?;
    panel.set("corner_radius", f64::from(RADIUS))?;
    panel.set("band", "overlay")?;
    panel.set("input", false)?;
    host.insert_on_top(&panel)?;
    let mut entries = Vec::with_capacity(clients.len());
    for (client, (size, place)) in clients.into_iter().zip(sizes.iter().zip(&laid.thumbnails)) {
        let title = short(&client.title().unwrap_or_default());
        let thumbnail = match thumbnail_of(host, &client, *size, *place) {
            Ok(node) => Some(node),
            Err(error) => {
                host.log_at(
                    LogLevel::Warn,
                    &format!("window-switcher: no thumbnail of {title:?}: {error}"),
                );
                None
            }
        };
        entries.push(Entry {
            client,
            title,
            thumbnail,
        });
    }
    shared.borrow_mut().open = Some(Open {
        panel,
        entries,
        chosen,
        laid,
        accent,
    });
    draw(shared)
}

/// A live thumbnail of `client` at `place`: a node scaled from the window's `size` to the place, holding a `view` of the window.
fn thumbnail_of(host: &Host, client: &Client, size: (f64, f64), place: Rect) -> gnoblin::Result<Node> {
    let window: u64 = client
        .id()?
        .parse()
        .map_err(|_| gnoblin::Fail::type_error("the window's id is not its node number"))?;
    let scale = if size.0 > 0.0 { place.width / size.0 } else { 1.0 };
    // A node of no size scales about its corner, so the window's top left stays at the place's.
    let holder = host.create_node("node")?;
    holder.set("x", place.x)?;
    holder.set("y", place.y)?;
    holder.set("scale", vec![scale, scale, 1.0])?;
    holder.set("band", "overlay")?;
    holder.set("input", false)?;
    let view = host.create_node("view")?;
    view.set("width", size.0)?;
    view.set("height", size.1)?;
    view.set("source", NodeId(window))?;
    view.set("corner_radius", (8.0 / scale).max(0.0))?;
    view.set("input", false)?;
    host.insert_on_top(&holder)?;
    view.insert_into(&holder, None)?;
    Ok(holder)
}

/// Draws the panel with the current choice.
fn draw(shared: &Shared) -> gnoblin::Result<()> {
    let mut switcher = shared.borrow_mut();
    let switcher = &mut *switcher;
    let Some(open) = switcher.open.as_ref() else {
        return Ok(());
    };
    let scale = open.panel.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    switcher.painter.paint(
        &open.panel,
        view(open),
        open.laid.panel.width,
        open.laid.panel.height,
        scale,
    )
}

/// The panel: a slot for each window, rows of `columns`, the chosen slot in the accent.
fn view(open: &Open) -> Element<'static, (), Theme, Renderer> {
    let (slot_width, slot_height) = open.laid.slot_size();
    let box_height = slot_height - layout::TITLE - 2.0 * INSET;
    let accent = open.accent;
    let slot = |index: usize, entry: &Entry| -> Element<'static, (), Theme, Renderer> {
        let chosen = index == open.chosen;
        let title = text(entry.title.clone())
            .size(13)
            .wrapping(Wrapping::None)
            .color(if chosen { look::TEXT } else { look::DIM })
            .width(Length::Fill)
            .align_x(Horizontal::Center);
        container(column![
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(box_height as f32)),
            container(title).padding([6, 0]).width(Length::Fill).clip(true),
        ])
        .padding(INSET as u16)
        .width(Length::Fixed(slot_width as f32))
        .height(Length::Fixed(slot_height as f32))
        .style(move |_| container::Style {
            background: chosen.then_some(Background::Color(Color { a: 0.28, ..accent })),
            border: Border {
                color: if chosen { accent } else { Color::TRANSPARENT },
                width: if chosen { 2.0 } else { 0.0 },
                radius: RADIUS.into(),
            },
            ..container::Style::default()
        })
        .into()
    };
    let mut rows = Column::new().spacing(GAP as f32);
    for (row, chunk) in open.entries.chunks(open.laid.columns.max(1)).enumerate() {
        let mut line = Row::new().spacing(GAP as f32);
        for (column, entry) in chunk.iter().enumerate() {
            line = line.push(slot(row * open.laid.columns + column, entry));
        }
        rows = rows.push(container(line).width(Length::Fill).align_x(Horizontal::Center));
    }
    container(rows)
        .padding(PAD as u16)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(look::PANEL)),
            border: Border {
                radius: RADIUS.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// Moves the choice by `delta`, wrapping.
fn choose(shared: &Shared, delta: i32) -> gnoblin::Result<()> {
    {
        let mut switcher = shared.borrow_mut();
        let Some(open) = switcher.open.as_mut() else {
            return Ok(());
        };
        open.chosen = keys::step(open.chosen, open.entries.len(), delta);
    }
    draw(shared)
}

/// Focuses and raises the chosen window (or the next one still open) and closes the switcher.
fn commit(shared: &Shared) -> gnoblin::Result<()> {
    let g = shared.borrow().g.clone();
    let target = shared.borrow().open.as_ref().and_then(|open| {
        let count = open.entries.len();
        (0..count)
            .map(|offset| &open.entries[(open.chosen + offset) % count].client)
            .find(|client| client.alive().unwrap_or(false))
            .cloned()
    });
    close(shared);
    match target {
        Some(client) => switch_to(&g, &client),
        None => Ok(()),
    }
}

/// Shows `client`'s workspace, brings it back if minimised, and focuses and raises it.
fn switch_to(g: &Gnoblin, client: &Client) -> gnoblin::Result<()> {
    if let Some(workspace) = client.workspace()?
        && !workspace.active()?
    {
        workspace.show_with(&ShowOptions {
            duration: SHOW_MS,
            progress: 0.0,
            output: None,
        })?;
    }
    if client.minimised()? {
        // std plays the restore motion; a plain write of `minimised` shows the window at once.
        WindowState::get(&g.objects()?.std()?)?.unminimise(client)?;
    }
    client.raise()?;
    client.focus()?;
    Ok(())
}

/// Closes the switcher: its panel and thumbnails go.
fn close(shared: &Shared) {
    let mut switcher = shared.borrow_mut();
    switcher.keys.close();
    let Some(open) = switcher.open.take() else {
        return;
    };
    for entry in open.entries {
        if let Some(thumbnail) = entry.thumbnail {
            let _ = thumbnail.destroy();
        }
    }
    let _ = open.panel.destroy();
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn a_long_title_is_cut_with_an_ellipsis() {
        assert_eq!(short("Terminal"), "Terminal");
        let long = "x".repeat(60);
        let cut = short(&long);
        assert_eq!(cut.chars().count(), 40);
        assert!(cut.ends_with('\u{2026}'));
    }
}
