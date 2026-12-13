//! Bundled plugin `overview`: every workspace of the output at once, each a card with its windows on it, as Wayfire's expo and
//! GNOME's overview show them.
//!
//! - It opens on the output under the pointer when the pointer rests in the hot corner (top left), when Super is tapped on its own
//!   (not in a window that inhibits the session's shortcuts), and with a four-finger pinch in on the touchpad; the same again, a
//!   pinch out or Escape closes it. A shortcut can open and close it too: `call "overview::toggle"`.
//! - The windows fly from their places to their workspace's card as it opens, and back as it closes.
//! - A click on a window shows its workspace and focuses it; a click on a card shows that workspace; a click elsewhere closes
//!   the overview. A window dragged to another card moves to that workspace, and a dropped window is raised.
//! - Its block of `config.kdl` sets the corner (`hot-corner`, or `none`), how long the pointer rests there (`hot-corner-delay`),
//!   whether Super taps (`super-tap`) and the pinch's fingers (`pinch-fingers`, or `false`).
//!
//! Gnoblin draws no UI: the plugin renders the backdrop, the cards and their names with iced (the tiny-skia renderer, on the CPU)
//! into a `buffer` node, in the session's accent and with a 12 pixel radius. Each window is a `view` node the compositor draws live,
//! a window of a workspace no output shows as well. The overview takes the pointer and the keyboard while it is open.
//!
//! To learn from: a hot corner, a tap of a modifier read by an input filter, a touchpad pinch, an export, views of windows that move
//! and scale with timed property writes, and a grab of the pointer for hit tests of the plugin's own.
//!
//! Turn it off with `overview false` in `config.kdl`.

mod config;
mod layout;
mod look;
mod picture;
mod tap;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gnoblin::hooks::Verdict;
use gnoblin::host::{GestureKind, GrabScope, Host, LogLevel, Node, NodeEvent, NodeId, Subscription};
use gnoblin::std::prelude::*;
use gnoblin::std::{ShowOptions, Workspace, Workspaces};
use gnoblin::{Client, Gnoblin, Val};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::{Background, Border, Color, Element, Length, Padding, Theme};
use iced_renderer::Renderer;
use iced_widget::{Space, Stack, column, container, text};

use config::Settings;
use layout::{LABEL, Rect};
use look::RADIUS;
use picture::Painter;
use tap::Tap;

/// How long opening and closing take, in seconds.
const MOTION_S: f64 = 0.25;
/// How far the pointer goes with the button down before a press on a window is a drag, in pixels.
const DRAG_PX: f64 = 6.0;
/// The left button's evdev code.
const BUTTON_LEFT: u64 = 0x110;
/// A pinch that ends below this scale opens the overview; above its inverse it closes it.
const PINCH_IN: f64 = 0.8;
/// The radius of a window's corners in the overview, on screen.
const WINDOW_RADIUS: f64 = 8.0;

/// One window in the overview.
struct Shown {
    client: Client,
    /// The card it is on.
    card: usize,
    /// The node holding its picture: a node scaled from the window's size to the card's, with a `view` of the window under it.
    holder: Node,
    /// Its place on the screen.
    real: Rect,
    /// Its place on its card.
    slot: Rect,
}

/// A press of the left button.
struct Press {
    /// The window pressed, by its place in [`Open::windows`].
    window: Option<usize>,
    /// The card pressed.
    card: Option<usize>,
    /// Where, globally.
    at: (f64, f64),
    /// The window's corner less the pointer, for a drag.
    grip: (f64, f64),
    dragging: bool,
}

/// The overview while it is open.
struct Open {
    output: Rect,
    /// The output's node, as the std library names outputs.
    output_id: u64,
    backdrop: Node,
    /// The pointer and keyboard grab, and the listener of the backdrop's input.
    grab: Option<Subscription>,
    listening: Option<Subscription>,
    /// Each card's workspace; `None` for the one card of a session that names no workspace.
    workspaces: Vec<Option<Workspace>>,
    names: Vec<String>,
    cards: Vec<Rect>,
    /// The card the output shows.
    shown: usize,
    /// Bottom to top.
    windows: Vec<Shown>,
    press: Option<Press>,
    accent: Color,
    /// The scale from the output to a card.
    scale: f64,
}

/// What the plugin keeps.
struct Overview {
    g: Gnoblin,
    painter: Painter,
    open: Option<Open>,
}

type Shared = Rc<RefCell<Overview>>;

thread_local! {
    /// The overview of this generation, for the taps the input filter posts from the compositor thread.
    static OVERVIEW: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (settings, problems) = config::read(&g.config()?);
    for problem in &problems {
        g.report_config(problem);
    }
    let host = g.host();
    let shared: Shared = Rc::new(RefCell::new(Overview {
        g: g.clone(),
        painter: Painter::new(),
        open: None,
    }));
    OVERVIEW.with(|overview| *overview.borrow_mut() = Some(Rc::clone(&shared)));
    ways_in(host, &shared, &settings);
    let exported = Rc::clone(&shared);
    let model = g.clone();
    host.export("overview::toggle", move |_| {
        toggle(&exported, model.host());
        Ok(Val::Bool(exported.borrow().open.is_some()))
    })?;
    g.log(&format!(
        "overview: hot corner {}, Super tap {}, pinch {}",
        settings.hot_corner.as_deref().unwrap_or("none"),
        if settings.super_tap { "on" } else { "off" },
        settings
            .pinch_fingers
            .map_or_else(|| "off".to_owned(), |fingers| format!("{fingers} fingers"))
    ));
    Ok(())
}

/// Claims the hot corner, the tap of Super and the pinch the settings name. One that cannot be claimed is logged; the others stand.
fn ways_in(host: &Host, shared: &Shared, settings: &Settings) {
    let warn = |what: &str, error: &dyn std::fmt::Display| {
        host.log_at(LogLevel::Warn, &format!("overview: {what} cannot be claimed: {error}"));
    };
    if let Some(corner) = &settings.hot_corner {
        let shared = Rc::clone(shared);
        if let Err(error) = host.bind_region(corner, settings.hot_corner_delay, move |host, event| {
            if event.pressed() {
                toggle(&shared, host);
            }
        }) {
            warn(&format!("the hot corner {corner}"), &error);
        }
    }
    if settings.super_tap {
        let tap = Arc::new(Tap::default());
        let poster = host.poster();
        if let Err(error) = host.input_filter(0, move |event, _| {
            if tap.tapped(event) {
                // Dropped unrun when the generation retires first.
                let _ = poster.post(|host| {
                    if let Some(shared) = OVERVIEW.with(|overview| overview.borrow().clone()) {
                        toggle(&shared, host);
                    }
                });
            }
            Verdict::Pass
        }) {
            warn("the tap of Super", &error);
        }
    }
    if let Some(fingers) = settings.pinch_fingers {
        let shared = Rc::clone(shared);
        if let Err(error) = host.bind_gesture(GestureKind::Pinch, fingers, move |host, step| {
            if step.phase != gnoblin::host::DragPhase::End {
                return;
            }
            let open = shared.borrow().open.is_some();
            if !open && step.scale < PINCH_IN {
                show(&shared, host);
            } else if open && step.scale > 1.0 / PINCH_IN {
                close(&shared, host, None, None);
            }
        }) {
            warn(&format!("the {fingers}-finger pinch"), &error);
        }
    }
}

/// Opens the overview, or closes it when it is open.
fn toggle(shared: &Shared, host: &Host) {
    if shared.borrow().open.is_some() {
        close(shared, host, None, None);
    } else {
        show(shared, host);
    }
}

/// Opens the overview, logging what fails.
fn show(shared: &Shared, host: &Host) {
    if let Err(error) = open(shared, host) {
        host.log_at(LogLevel::Warn, &format!("overview: it cannot open: {error}"));
        close(shared, host, None, None);
    }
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

/// The output under the pointer (or the first one): its rectangle and its node.
fn output_under_pointer(host: &Host) -> Option<(Rect, u64)> {
    let pointer = seat(host).and_then(|seat| Some((seat.get_f64("pointer_x").ok()?, seat.get_f64("pointer_y").ok()?)));
    let outputs: Vec<(Rect, u64)> = host
        .outputs()
        .ok()?
        .into_iter()
        .filter_map(|output| {
            Some((
                Rect::new(
                    output.get_f64("x").ok()?,
                    output.get_f64("y").ok()?,
                    output.get_f64("width").ok()?,
                    output.get_f64("height").ok()?,
                ),
                output.id().0,
            ))
        })
        .collect();
    pointer
        .and_then(|(x, y)| outputs.iter().find(|(rect, _)| rect.contains(x, y)).copied())
        .or_else(|| outputs.first().copied())
}

/// A window's rectangle on the screen.
fn rect_of(client: &Client) -> Rect {
    Rect::new(
        client.x().unwrap_or(0.0),
        client.y().unwrap_or(0.0),
        client.width().unwrap_or(0.0),
        client.height().unwrap_or(0.0),
    )
}

/// Sets `property` of `node` to `value` over the overview's motion, or at once with reduced motion.
fn move_to(node: &Node, property: &str, value: impl Into<gnoblin::host::Value>, animate: bool) -> gnoblin::Result<()> {
    if animate {
        node.set_animated(property, value, MOTION_S)?;
    } else {
        node.set(property, value)?;
    }
    Ok(())
}

/// Whether the session asks for motion.
fn animates(g: &Gnoblin) -> bool {
    !g.appearance()
        .and_then(|appearance| appearance.reduced_motion())
        .unwrap_or(false)
}

/// Opens the overview on the output under the pointer.
fn open(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let g = shared.borrow().g.clone();
    let Some((output, output_id)) = output_under_pointer(host) else {
        return Ok(());
    };
    let objects = g.objects()?.std()?;
    let library = Workspaces::get(&objects)?;
    let mut workspaces: Vec<Option<Workspace>> = library.list()?.into_iter().map(Some).collect();
    if workspaces.is_empty() {
        workspaces.push(None);
    }
    let names: Vec<String> = workspaces
        .iter()
        .map(|workspace| match workspace {
            Some(workspace) => workspace
                .name()
                .ok()
                .filter(|name| !name.is_empty())
                .or_else(|| workspace.id().ok())
                .unwrap_or_default(),
            None => "Desktop".to_owned(),
        })
        .collect();
    let id_of = |workspace: &Option<Workspace>| workspace.as_ref().and_then(|workspace| workspace.id().ok());
    let shown_id = library.of_output(output_id)?.and_then(|workspace| workspace.id().ok());
    let shown = workspaces
        .iter()
        .position(|workspace| id_of(workspace).is_some() && id_of(workspace) == shown_id)
        .or_else(|| {
            workspaces.iter().position(|workspace| {
                workspace
                    .as_ref()
                    .is_some_and(|workspace| workspace.active().unwrap_or(false))
            })
        })
        .unwrap_or(0);
    let cards = layout::cards(output, workspaces.len());
    let scale = cards[0].width / output.width.max(1.0);
    let accent = look::accent(&g.appearance()?.accent().unwrap_or_default());
    let animate = animates(&g);

    // Most recently focused on top.
    let rank: HashMap<String, usize> = g
        .focus()?
        .history()?
        .iter()
        .enumerate()
        .filter_map(|(rank, client)| Some((client.id().ok()?, rank)))
        .collect();
    let mut members: Vec<(usize, Client)> = Vec::new();
    for (card, workspace) in workspaces.iter().enumerate() {
        let clients = match workspace {
            Some(workspace) => workspace
                .clients()?
                .map(|clients| clients.members())
                .transpose()?
                .unwrap_or_default(),
            None => g.clients()?.to_list()?,
        };
        for client in clients {
            if client.alive().unwrap_or(false) && !client.minimised().unwrap_or(false) {
                members.push((card, client));
            }
        }
    }
    members.sort_by_key(|(_, client)| {
        std::cmp::Reverse(
            client
                .id()
                .ok()
                .and_then(|id| rank.get(&id).copied())
                .unwrap_or(usize::MAX),
        )
    });

    let backdrop = host.create_node("buffer")?;
    backdrop.set("name", "overview")?;
    backdrop.set("label", "overview")?;
    backdrop.set("x", output.x)?;
    backdrop.set("y", output.y)?;
    backdrop.set("width", output.width)?;
    backdrop.set("height", output.height)?;
    backdrop.set("band", "overlay")?;
    backdrop.set("opacity", if animate { 0.0 } else { 1.0 })?;
    host.insert_on_top(&backdrop)?;

    let mut windows = Vec::with_capacity(members.len());
    for (card, client) in members {
        let real = rect_of(&client);
        if real.width <= 0.0 || real.height <= 0.0 {
            continue;
        }
        let slot = layout::place(real, output, cards[card]);
        let holder = match holder_of(host, &client, real) {
            Ok(holder) => holder,
            Err(error) => {
                host.log_at(LogLevel::Warn, &format!("overview: a window cannot be shown: {error}"));
                continue;
            }
        };
        windows.push(Shown {
            client,
            card,
            holder,
            real,
            slot,
        });
    }
    shared.borrow_mut().open = Some(Open {
        output,
        output_id,
        backdrop: backdrop.clone(),
        grab: None,
        listening: None,
        workspaces,
        names,
        cards,
        shown,
        windows,
        press: None,
        accent,
        scale,
    });
    draw(shared)?;

    // Each window starts where it is (one of the shown workspace) or faded out on its card (another's), and goes to its card.
    {
        let overview = shared.borrow();
        let Some(open) = overview.open.as_ref() else {
            return Ok(());
        };
        for window in &open.windows {
            let start = if window.card == open.shown {
                (window.real, 1.0, 1.0)
            } else {
                (window.slot, open.scale, 0.0)
            };
            window.holder.set("x", start.0.x)?;
            window.holder.set("y", start.0.y)?;
            window.holder.set("scale", vec![start.1, start.1, 1.0])?;
            window.holder.set("opacity", if animate { start.2 } else { 1.0 })?;
            move_to(&window.holder, "x", window.slot.x, animate)?;
            move_to(&window.holder, "y", window.slot.y, animate)?;
            move_to(&window.holder, "scale", vec![open.scale, open.scale, 1.0], animate)?;
            move_to(&window.holder, "opacity", 1.0, animate)?;
        }
        move_to(&open.backdrop, "opacity", 1.0, animate)?;
    }

    let grab = host.grab_input(&backdrop, GrabScope::Both)?;
    let listening = {
        let shared = Rc::clone(shared);
        host.on_node_event(&backdrop, move |host, event| {
            if let Err(error) = input(&shared, host, event) {
                host.log_at(LogLevel::Warn, &format!("overview: {error}"));
            }
        })?
    };
    if let Some(open) = shared.borrow_mut().open.as_mut() {
        open.grab = Some(grab);
        open.listening = Some(listening);
    }
    Ok(())
}

/// A node holding a live picture of `client`, `real` its rectangle: a node of no size (so it scales about its corner) with a
/// `view` of the window under it, over the backdrop.
fn holder_of(host: &Host, client: &Client, real: Rect) -> gnoblin::Result<Node> {
    let window: u64 = client
        .id()?
        .parse()
        .map_err(|_| gnoblin::Fail::type_error("the window's id is not its node number"))?;
    let holder = host.create_node("node")?;
    holder.set("band", "overlay")?;
    holder.set("input", false)?;
    let view = host.create_node("view")?;
    view.set("width", real.width)?;
    view.set("height", real.height)?;
    view.set("source", NodeId(window))?;
    view.set("input", false)?;
    host.insert_on_top(&holder)?;
    view.insert_into(&holder, None)?;
    Ok(holder)
}

/// Draws the backdrop: the cards, each with its name, the shown workspace's outlined in the accent.
fn draw(shared: &Shared) -> gnoblin::Result<()> {
    let mut overview = shared.borrow_mut();
    let overview = &mut *overview;
    let Some(open) = overview.open.as_ref() else {
        return Ok(());
    };
    let scale = open.backdrop.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    overview
        .painter
        .paint(&open.backdrop, view(open), open.output.width, open.output.height, scale)?;
    // A window's corners follow the card's scale, so they are as round on screen at any size.
    for window in &open.windows {
        if let Some(view) = window.holder.children()?.first() {
            view.set("corner_radius", WINDOW_RADIUS / open.scale)?;
        }
    }
    Ok(())
}

/// The backdrop's picture: each card where [`layout::cards`] puts it.
fn view(open: &Open) -> Element<'static, (), Theme, Renderer> {
    let mut layers = Stack::new().width(Length::Fill).height(Length::Fill);
    for (index, card) in open.cards.iter().enumerate() {
        let shown = index == open.shown;
        let accent = open.accent;
        let name = text(open.names[index].clone())
            .size(15)
            .color(if shown { look::TEXT } else { look::DIM })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center);
        let face = container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fixed(card.width as f32))
            .height(Length::Fixed(card.height as f32))
            .style(move |_| container::Style {
                background: Some(Background::Color(look::CARD)),
                border: Border {
                    color: if shown { accent } else { Color::TRANSPARENT },
                    width: if shown { 3.0 } else { 0.0 },
                    radius: RADIUS.into(),
                },
                ..container::Style::default()
            });
        let placed = container(column![
            face,
            container(name)
                .width(Length::Fixed(card.width as f32))
                .height(Length::Fixed(LABEL as f32)),
        ])
        .padding(Padding {
            top: (card.y - open.output.y) as f32,
            left: (card.x - open.output.x) as f32,
            right: 0.0,
            bottom: 0.0,
        });
        layers = layers.push(placed);
    }
    container(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(look::BACKDROP)),
            ..container::Style::default()
        })
        .into()
}

/// The window at the global point, topmost first, by its place in [`Open::windows`].
fn window_at(open: &Open, x: f64, y: f64) -> Option<usize> {
    open.windows.iter().rposition(|window| window.slot.contains(x, y))
}

/// Input to the backdrop while the overview holds the pointer and the keyboard.
fn input(shared: &Shared, host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    let output = match shared.borrow().open.as_ref() {
        Some(open) => open.output,
        None => return Ok(()),
    };
    let (x, y) = (output.x + event.x, output.y + event.y);
    match event.kind.as_str() {
        "key" if event.pressed && matches!(event.key.as_str(), "Escape" | "Return" | "KP_Enter") => {
            close(shared, host, None, None);
        }
        "press" if event.button == BUTTON_LEFT => {
            let mut overview = shared.borrow_mut();
            let Some(open) = overview.open.as_mut() else {
                return Ok(());
            };
            let window = window_at(open, x, y);
            let grip = window.map_or((0.0, 0.0), |index| {
                (open.windows[index].slot.x - x, open.windows[index].slot.y - y)
            });
            open.press = Some(Press {
                window,
                card: layout::card_at(&open.cards, x, y),
                at: (x, y),
                grip,
                dragging: false,
            });
        }
        "motion" => drag(shared, host, x, y)?,
        "release" if event.button == BUTTON_LEFT => released(shared, host, x, y)?,
        _ => {}
    }
    Ok(())
}

/// The pointer moved: a pressed window that went far enough follows it.
fn drag(shared: &Shared, host: &Host, x: f64, y: f64) -> gnoblin::Result<()> {
    let overview = &mut *shared.borrow_mut();
    let Some(open) = overview.open.as_mut() else {
        return Ok(());
    };
    let Some(press) = open.press.as_mut() else {
        return Ok(());
    };
    let Some(index) = press.window else {
        return Ok(());
    };
    if !press.dragging {
        if (x - press.at.0).hypot(y - press.at.1) < DRAG_PX {
            return Ok(());
        }
        press.dragging = true;
        host.insert_on_top(&open.windows[index].holder)?;
    }
    let holder = &open.windows[index].holder;
    holder.set("x", x + press.grip.0)?;
    holder.set("y", y + press.grip.1)?;
    Ok(())
}

/// The left button went up: a drag drops its window on a card, a click picks a window or a workspace, and a click on neither
/// closes the overview.
fn released(shared: &Shared, host: &Host, x: f64, y: f64) -> gnoblin::Result<()> {
    let (press, animate) = {
        let mut overview = shared.borrow_mut();
        let animate = animates(&overview.g);
        let Some(open) = overview.open.as_mut() else {
            return Ok(());
        };
        (open.press.take(), animate)
    };
    let Some(press) = press else {
        return Ok(());
    };
    if press.dragging
        && let Some(index) = press.window
    {
        return dropped(shared, index, x, y, animate);
    }
    let picked = {
        let overview = shared.borrow();
        let Some(open) = overview.open.as_ref() else {
            return Ok(());
        };
        let window = press
            .window
            .filter(|index| window_at(open, x, y) == Some(*index))
            .map(|index| (open.windows[index].card, open.windows[index].client.clone()));
        let card = press
            .card
            .filter(|card| layout::card_at(&open.cards, x, y) == Some(*card));
        (window, card)
    };
    match picked {
        (Some((card, client)), _) => close(shared, host, Some(card), Some(client)),
        (None, Some(card)) => close(shared, host, Some(card), None),
        (None, None) => close(shared, host, None, None),
    }
    Ok(())
}

/// A dragged window let go at `x`, `y`: on another workspace's card it moves there; it then flies to its place on its card. The
/// drag drew it over the other windows, so it is raised: on its workspace it stays over the windows it was drawn over, and the
/// overview's order of windows, which picks the topmost under a click, puts it last.
fn dropped(shared: &Shared, index: usize, x: f64, y: f64, animate: bool) -> gnoblin::Result<()> {
    let overview = &mut *shared.borrow_mut();
    let Some(open) = overview.open.as_mut() else {
        return Ok(());
    };
    if let Some(card) = layout::card_at(&open.cards, x, y)
        && card != open.windows[index].card
        && let Some(workspace) = open.workspaces[card].as_ref()
        && open.windows[index].client.move_to_workspace(workspace)?
    {
        let window = &mut open.windows[index];
        window.card = card;
        window.real = rect_of(&window.client);
    }
    open.windows[index..].rotate_left(1);
    let last = open.windows.len() - 1;
    let window = &mut open.windows[last];
    window.slot = layout::place(window.real, open.output, open.cards[window.card]);
    move_to(&window.holder, "x", window.slot.x, animate)?;
    move_to(&window.holder, "y", window.slot.y, animate)?;
    window.client.raise()?;
    Ok(())
}

/// Closes the overview. `card` is the workspace to show (the one shown stays when `None`) and `focus` the window to focus. The
/// windows of the workspace shown then fly back to their places and the rest fade, then every node of the overview goes.
fn close(shared: &Shared, host: &Host, card: Option<usize>, focus: Option<Client>) {
    let (open, animate) = {
        let mut overview = shared.borrow_mut();
        let animate = animates(&overview.g);
        (overview.open.take(), animate)
    };
    let Some(mut open) = open else {
        return;
    };
    for subscription in [open.grab.take(), open.listening.take()].into_iter().flatten() {
        let _ = subscription.unsubscribe();
    }
    let target = card.unwrap_or(open.shown);
    if target != open.shown
        && let Some(workspace) = open.workspaces[target].as_ref()
        && let Err(error) = workspace.show_with(&ShowOptions {
            duration: 0.0,
            progress: 0.0,
            output: Some(open.output_id),
        })
    {
        host.log_at(
            LogLevel::Warn,
            &format!("overview: the workspace cannot be shown: {error}"),
        );
    }
    if let Some(client) = focus {
        let focused = (|| -> gnoblin::Result<()> {
            client.raise()?;
            client.focus()?;
            Ok(())
        })();
        if let Err(error) = focused {
            host.log_at(
                LogLevel::Warn,
                &format!("overview: the window cannot be focused: {error}"),
            );
        }
    }
    let mut leaving: Vec<NodeId> = vec![open.backdrop.id()];
    for window in &open.windows {
        leaving.push(window.holder.id());
        let back = (|| -> gnoblin::Result<()> {
            if window.card == target {
                let real = rect_of(&window.client);
                move_to(&window.holder, "x", real.x, animate)?;
                move_to(&window.holder, "y", real.y, animate)?;
                move_to(&window.holder, "scale", vec![1.0, 1.0, 1.0], animate)?;
            } else {
                move_to(&window.holder, "opacity", 0.0, animate)?;
            }
            Ok(())
        })();
        if let Err(error) = back {
            host.log_at(LogLevel::Debug, &format!("overview: a window's way back: {error}"));
        }
    }
    let _ = move_to(&open.backdrop, "opacity", 0.0, animate);
    let destroy = move |host: &Host| {
        for node in &leaving {
            let _ = host.node(*node).destroy();
        }
    };
    if animate {
        let ms = (MOTION_S * 1000.0) as u32;
        if let Err(error) = host.after(ms, destroy.clone()) {
            host.log_at(LogLevel::Warn, &format!("overview: its nodes go at once: {error}"));
            destroy(host);
        }
    } else {
        destroy(host);
    }
}
