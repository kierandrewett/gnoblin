//! Bundled plugin `overview`: every workspace of the output at once, each a card with its windows on it, as Wayfire's expo and
//! GNOME's overview show them.
//!
//! - It opens on the output under the pointer when the pointer rests in the hot corner (top left), when Super is tapped on its own
//!   (not in a window that inhibits the session's shortcuts), and with a four-finger pinch in on the touchpad; the same again, a
//!   pinch out or Escape closes it. A shortcut can open and close it too: `call "overview::toggle"`.
//! - The windows fly from their places to their workspace's card as it opens, and back as it closes, each with its frame: the
//!   titlebar and the shadow scale with the window. While the overview shows a window, the window itself is hidden in its own
//!   place, so it is never drawn twice; it is shown there again in the frame its picture goes.
//! - Opening and closing are one motion that can turn round ([`motion`]). Super, the hot corner, a pinch or Escape while it plays
//!   turns it back from where the windows are, in the share of the time they have come: never a second set of pictures, never
//!   a jump. Closing changes nothing on the desktop until the windows are home; turned back before then, it changes nothing.
//! - A click on a window shows its workspace and focuses it; a click on a card shows that workspace; a click elsewhere closes
//!   the overview. A window dragged to another card moves to that workspace, and a dropped window is raised.
//! - Its block of `config.kdl` sets the corner (`hot-corner`, or `none`), how long the pointer rests there (`hot-corner-delay`),
//!   whether Super taps (`super-tap`) and the pinch's fingers (`pinch-fingers`, or `false`).
//!
//! Gnoblin draws no UI: the plugin renders the backdrop, the cards and their names with iced (the tiny-skia renderer, on the CPU)
//! into a `buffer` node, in the session's accent and with a 12 pixel radius. Each window is a `view` node the compositor draws live,
//! a window of a workspace no output shows as well. The view's source is the window's node, so it draws the window's whole subtree:
//! its surface and the frame `window-frames` puts under it. The view covers the window's `extent`, the area that subtree draws
//! into, through an orthographic `camera` of its own centred on it, and is `transparent`, so the titlebar above the window and the
//! shadow round it are in the picture. The overview takes the pointer and the keyboard from when it opens until it has closed.
//!
//! To learn from: a hot corner, a tap of a modifier read by an input filter, a touchpad pinch, an export, views of a window's whole
//! subtree, a window hidden in its place while a view shows it, an interruptible motion of timed property writes, and a grab of
//! the pointer for hit tests of the plugin's own.
//!
//! Turn it off with `overview false` in `config.kdl`.

mod config;
mod layout;
mod look;
mod motion;
mod picture;
mod tap;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gnoblin::hooks::Verdict;
use gnoblin::input::{GestureKind, GrabScope};
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ShowOptions, Workspace, Workspaces};
use gnoblin::tree::{Node, NodeEvent, NodeId, Timing, Value};
use gnoblin::{Client, Gnoblin, Host, LogLevel, Subscription, Val};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::{Background, Border, Color, Element, Length, Padding, Theme};
use iced_renderer::Renderer;
use iced_widget::{Space, Stack, column, container, text};

use config::Settings;
use layout::{LABEL, Rect};
use look::RADIUS;
use motion::Motion;
use picture::Painter;
use tap::Tap;

/// How far the pointer goes with the button down before a press on a window is a drag, in pixels.
const DRAG_PX: f64 = 6.0;
/// The left button's evdev code.
const BUTTON_LEFT: u64 = 0x110;
/// A pinch that ends below this scale opens the overview; above its inverse it closes it.
const PINCH_IN: f64 = 0.8;
/// How far the camera of a window's view stands from the window: any distance in front of it, as the camera is orthographic.
const EYE: f64 = 100.0;
/// How long after a leg's end the plugin takes the motion as over, in milliseconds: the compositor starts a timed write when the
/// write reaches it, a frame or so after the plugin made it, and the curve has all but stopped by then.
const LANDING_SLACK_MS: u32 = 16;

/// One window in the overview.
struct Shown {
    client: Client,
    /// The window's node: the view's source, and what is hidden in its place while the view shows it.
    window: Node,
    /// The card it is on.
    card: usize,
    /// The node holding its picture: a node scaled from the window's size to the card's, with the view and its camera under it.
    holder: Node,
    /// Its frame's place on the screen: the window's `extent`, where the window and what it draws round it (the titlebar, the
    /// shadow) are.
    real: Rect,
    /// Its frame's place on its card.
    slot: Rect,
    /// Whether the plugin hid the window in its place, to show it there again when the overview has closed.
    hid: bool,
    /// Whether the window was on the workspace shown but not drawn when the overview opened (a layout that shows one window at a
    /// time hides the rest): it fades on its card as a window of another workspace does, and stays hidden.
    asleep: bool,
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

/// Where the overview is going.
enum Heading {
    /// Opening, or open.
    In,
    /// Closing. Once the windows are home the output shows the workspace of `card` and `focus` has the keyboard.
    Out { card: usize, focus: Option<Client> },
}

/// The overview from when it starts to open until it has closed.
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
    heading: Heading,
    /// The leg the motion plays now, and the timer that ends it.
    motion: Motion,
    landing: Option<Subscription>,
    /// Counts the legs, so a timer of a leg that was turned round does nothing.
    leg: u64,
}

impl Open {
    /// The card whose windows are in their places when the motion is at `0`: the one the output shows while it opens, the one it
    /// will show while it closes.
    fn home(&self) -> usize {
        match self.heading {
            Heading::In => self.shown,
            Heading::Out { card, .. } => card,
        }
    }
}

/// What the plugin keeps.
struct Overview {
    g: Gnoblin,
    painter: Painter,
    /// `Some` from when it starts to open until it has closed: there is never more than one.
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
    // A reload or an exit while the overview is up takes it away at once, so no window stays hidden.
    let retiring = Rc::clone(&shared);
    host.on_shutdown(move |host| {
        let open = retiring.borrow_mut().open.take();
        if let Some(open) = open {
            tear_down(host, open);
        }
    })?;
    let exported = Rc::clone(&shared);
    let model = g.clone();
    host.export("overview::toggle", move |_| {
        toggle(&exported, model.host());
        Ok(Val::Bool(opening(&exported)))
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
            if step.phase != gnoblin::input::DragPhase::End {
                return;
            }
            if step.scale < PINCH_IN {
                show(&shared, host);
            } else if step.scale > 1.0 / PINCH_IN {
                close(&shared, host, None, None);
            }
        }) {
            warn(&format!("the {fingers}-finger pinch"), &error);
        }
    }
}

/// Whether the overview is opening or open.
fn opening(shared: &Shared) -> bool {
    shared
        .borrow()
        .open
        .as_ref()
        .is_some_and(|open| matches!(open.heading, Heading::In))
}

/// Opens the overview, or closes it when it is opening or open.
fn toggle(shared: &Shared, host: &Host) {
    if opening(shared) {
        close(shared, host, None, None);
    } else {
        show(shared, host);
    }
}

/// Opens the overview: turns a closing round, or opens it from the desktop. Logs what fails.
fn show(shared: &Shared, host: &Host) {
    let turned = match shared.borrow_mut().open.as_mut() {
        Some(open) if matches!(open.heading, Heading::Out { .. }) => {
            open.heading = Heading::In;
            true
        }
        Some(_) => return,
        None => false,
    };
    let result = if turned {
        steer(shared, host)
    } else {
        open(shared, host)
    };
    if let Err(error) = result {
        host.log_at(LogLevel::Warn, &format!("overview: it cannot open: {error}"));
        if let Some(open) = shared.borrow_mut().open.take() {
            tear_down(host, open);
        }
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

/// The node of `client`'s window.
fn window_of(host: &Host, client: &Client) -> gnoblin::Result<Node> {
    let window: u64 = client
        .id()?
        .parse()
        .map_err(|_| gnoblin::Fail::type_error("the window's id is not its node number"))?;
    Ok(host.node(NodeId(window)))
}

/// The area `window`'s subtree draws into, `[x, y, width, height]` from the top-left of the window's rectangle: its `extent`, or
/// the window's own `width` by `height` until the compositor has written one.
fn extent_of(window: &Node, client: &Client) -> [f64; 4] {
    match window.get("extent") {
        Ok(Value::List(area)) if area.len() == 4 && area[2] > 0.0 && area[3] > 0.0 => {
            [area[0], area[1], area[2], area[3]]
        }
        _ => [
            0.0,
            0.0,
            client.width().unwrap_or(0.0).round(),
            client.height().unwrap_or(0.0).round(),
        ],
    }
}

/// Where the frame of `client`'s window is on the screen: its extent, placed at the window.
fn frame_of(window: &Node, client: &Client) -> Rect {
    let [left, top, width, height] = extent_of(window, client);
    Rect::new(
        client.x().unwrap_or(0.0) + left,
        client.y().unwrap_or(0.0) + top,
        width,
        height,
    )
}

/// Whether the session asks for motion.
fn animates(g: &Gnoblin) -> bool {
    !g.appearance()
        .and_then(|appearance| appearance.reduced_motion())
        .unwrap_or(false)
}

/// Opens the overview on the output under the pointer, from the desktop.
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
    let mut open = Open {
        output,
        output_id,
        backdrop,
        grab: None,
        listening: None,
        workspaces,
        names,
        cards,
        shown,
        windows: Vec::with_capacity(members.len()),
        press: None,
        accent,
        scale,
        heading: Heading::In,
        motion: Motion::rest(0.0, Instant::now()),
        landing: None,
        leg: 0,
    };
    if let Err(error) = furnish(shared, host, &mut open, members) {
        tear_down(host, open);
        return Err(error);
    }
    shared.borrow_mut().open = Some(open);
    draw(shared)?;
    steer(shared, host)
}

/// Puts the backdrop over the output and a picture of each window of `members` (with its card) where the window is, and takes
/// the pointer and the keyboard.
fn furnish(shared: &Shared, host: &Host, open: &mut Open, members: Vec<(usize, Client)>) -> gnoblin::Result<()> {
    let backdrop = &open.backdrop;
    backdrop.set("name", "overview")?;
    backdrop.set("label", "overview")?;
    backdrop.set("x", open.output.x)?;
    backdrop.set("y", open.output.y)?;
    backdrop.set("width", open.output.width)?;
    backdrop.set("height", open.output.height)?;
    backdrop.set("band", "overlay")?;
    backdrop.set("opacity", 0.0)?;
    host.insert_on_top(backdrop)?;

    for (card, client) in members {
        let window = window_of(host, &client)?;
        let real = frame_of(&window, &client);
        if real.width <= 0.0 || real.height <= 0.0 {
            continue;
        }
        let holder = match holder_of(host, &window, &client) {
            Ok(holder) => holder,
            Err(error) => {
                host.log_at(LogLevel::Warn, &format!("overview: a window cannot be shown: {error}"));
                continue;
            }
        };
        let asleep = card == open.shown && !window.get_bool("visible").unwrap_or(true);
        let slot = layout::place(real, open.output, open.cards[card]);
        let shown = Shown {
            client,
            window,
            card,
            holder,
            real,
            slot,
            hid: false,
            asleep,
        };
        stand(&shown, false, open.shown, open.scale, None)?;
        open.windows.push(shown);
    }

    open.grab = Some(host.grab_input(&open.backdrop, GrabScope::Both)?);
    let shared = Rc::clone(shared);
    open.listening = Some(host.on_node_event(&open.backdrop, move |host, event| {
        if let Err(error) = input(&shared, host, event) {
            host.log_at(LogLevel::Warn, &format!("overview: {error}"));
        }
    })?);
    Ok(())
}

/// A node holding a live picture of `window`, `client`'s window, and the frame round it: a node of no size (so it scales about
/// its corner, the frame's top-left) with a `view` of the window's whole subtree under it, over the backdrop. The view's own
/// orthographic camera looks at the middle of the window's extent, so the picture is the extent, the titlebar above the window
/// included; it is clear where the subtree draws nothing, so the shadow and the rounded corners fall on the card.
fn holder_of(host: &Host, window: &Node, client: &Client) -> gnoblin::Result<Node> {
    let [left, top, width, height] = extent_of(window, client);
    let holder = host.create_node("node")?;
    holder.set("band", "overlay")?;
    holder.set("input", false)?;
    host.insert_on_top(&holder)?;
    let camera = host.create_node("camera")?;
    camera.set("x", left + width / 2.0)?;
    camera.set("y", top + height / 2.0)?;
    camera.set("z", EYE)?;
    camera.insert_into(&holder, None)?;
    let view = host.create_node("view")?;
    view.set("width", width)?;
    view.set("height", height)?;
    view.set("transparent", true)?;
    view.set("camera", camera.id())?;
    view.set("source", window.id())?;
    view.set("input", false)?;
    view.insert_into(&holder, None)?;
    Ok(holder)
}

/// Stands `window`'s picture at an end of the motion: on its card, or else in its own place when it is on `home`'s card and is
/// shown there once the overview has closed, and otherwise faded out on its card. Over `timing` when given, else at once.
fn stand(window: &Shown, on_card: bool, home: usize, scale: f64, timing: Option<&Timing>) -> gnoblin::Result<()> {
    let (at, size, opacity) = if on_card {
        (window.slot, scale, 1.0)
    } else if window.card == home && !window.asleep {
        (window.real, 1.0, 1.0)
    } else {
        (window.slot, scale, 0.0)
    };
    put(&window.holder, "x", at.x, timing)?;
    put(&window.holder, "y", at.y, timing)?;
    put(&window.holder, "scale", vec![size, size, 1.0], timing)?;
    put(&window.holder, "opacity", opacity, timing)
}

/// Writes `property` of `node`: over `timing` when given, else at once.
fn put(node: &Node, property: &str, value: impl Into<Value>, timing: Option<&Timing>) -> gnoblin::Result<()> {
    match timing {
        Some(timing) => node.set_timed(property, value, timing)?,
        None => node.set(property, value)?,
    }
    Ok(())
}

/// Starts the leg of the motion toward where the overview is heading (the cards while it opens, the desktop while it closes)
/// from where it is now, and the timer that ends it. Each window the overview shows is hidden in its own place first.
fn steer(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let landed_now = {
        let mut overview = shared.borrow_mut();
        let animate = animates(&overview.g);
        let Some(open) = overview.open.as_mut() else {
            return Ok(());
        };
        // The windows that fly to and from their places are hidden there: the ones the output shows as it opens, and those of
        // the workspace it will show as it closes. A window std showed meanwhile (one dropped on the shown workspace's card)
        // is hidden too. The windows of a workspace another output shows stay there.
        let home = open.home();
        for window in &mut open.windows {
            if window.card == home
                && window.window.get_bool("visible").unwrap_or(false)
                && window.window.set("visible", false).is_ok()
            {
                window.hid = true;
            }
        }
        let on_cards = matches!(open.heading, Heading::In);
        let now = Instant::now();
        let to = if on_cards { 1.0 } else { 0.0 };
        open.motion = if animate {
            open.motion.toward(to, now)
        } else {
            Motion::rest(to, now)
        };
        let timing = (open.motion.seconds() > 0.0).then(|| Timing {
            seconds: open.motion.seconds(),
            delay: 0.0,
            tween: None,
            samples: motion::curve(),
        });
        for window in &open.windows {
            stand(window, on_cards, home, open.scale, timing.as_ref())?;
        }
        put(&open.backdrop, "opacity", to, timing.as_ref())?;
        if let Some(landing) = open.landing.take() {
            let _ = landing.unsubscribe();
        }
        open.leg += 1;
        let leg = open.leg;
        if timing.is_some() {
            let ms = open.motion.left(now).as_millis() as u32 + LANDING_SLACK_MS;
            let shared = Rc::clone(shared);
            open.landing = Some(host.after(ms, move |host| landed(&shared, host, leg))?);
            None
        } else {
            Some(leg)
        }
    };
    if let Some(leg) = landed_now {
        landed(shared, host, leg);
    }
    Ok(())
}

/// The leg `leg` of the motion has played out. Unless it was turned round meanwhile: open, the overview stays; closed, the desktop
/// takes over ([`finish`]).
fn landed(shared: &Shared, host: &Host, leg: u64) {
    let closed = {
        let mut overview = shared.borrow_mut();
        let Some(open) = overview.open.as_mut() else {
            return;
        };
        if open.leg != leg {
            return;
        }
        // The timer has fired: it is gone.
        open.landing = None;
        matches!(open.heading, Heading::Out { .. })
    };
    if closed {
        finish(shared, host);
    }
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
        .paint(&open.backdrop, view(open), open.output.width, open.output.height, scale)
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

/// Input to the backdrop while the overview holds the pointer and the keyboard. While it closes it takes none: only a toggle
/// turns a closing round.
fn input(shared: &Shared, host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    let output = match shared.borrow().open.as_ref() {
        Some(open) if matches!(open.heading, Heading::In) => open.output,
        _ => return Ok(()),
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
        window.real = frame_of(&window.window, &window.client);
        window.asleep = false;
    }
    open.windows[index..].rotate_left(1);
    let last = open.windows.len() - 1;
    let window = &mut open.windows[last];
    window.slot = layout::place(window.real, open.output, open.cards[window.card]);
    let timing = animate.then(|| Timing {
        seconds: motion::FULL_S,
        delay: 0.0,
        tween: None,
        samples: motion::curve(),
    });
    put(&window.holder, "x", window.slot.x, timing.as_ref())?;
    put(&window.holder, "y", window.slot.y, timing.as_ref())?;
    window.client.raise()?;
    Ok(())
}

/// Closes the overview: the windows of the workspace it will show (`card`, or the one shown for `None`) fly back to their places
/// and the rest fade. Once they are home, the output shows that workspace and `focus` gets the keyboard ([`finish`]). A closing
/// already under way keeps where it was going.
fn close(shared: &Shared, host: &Host, card: Option<usize>, focus: Option<Client>) {
    {
        let mut overview = shared.borrow_mut();
        let Some(open) = overview.open.as_mut() else {
            return;
        };
        if matches!(open.heading, Heading::Out { .. }) {
            return;
        }
        let card = card.unwrap_or(open.shown);
        // Their places now: a window may have been moved to this workspace, or moved while the overview was open.
        for window in &mut open.windows {
            window.real = frame_of(&window.window, &window.client);
        }
        open.heading = Heading::Out { card, focus };
    }
    if let Err(error) = steer(shared, host) {
        host.log_at(LogLevel::Warn, &format!("overview: it closes at once: {error}"));
        finish(shared, host);
    }
}

/// The overview has closed: the output shows the workspace it closed to, each window that flew home is shown in its place in the
/// same frame its picture goes, the window picked gets the keyboard, and every node, grab and listener of the overview goes.
fn finish(shared: &Shared, host: &Host) {
    let Some(mut open) = shared.borrow_mut().open.take() else {
        return;
    };
    let Heading::Out { card, focus } = std::mem::replace(&mut open.heading, Heading::In) else {
        // Only a closing finishes; an opening that fails is torn down.
        tear_down(host, open);
        return;
    };
    if card != open.shown
        && let Some(workspace) = open.workspaces[card].as_ref()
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
    // The windows the overview hid and those of the workspace it switched to are shown in their places when their workspace is
    // shown now. The rest stay hidden, as std hides the windows of a workspace no output shows.
    for window in &mut open.windows {
        let shown = open.workspaces[window.card]
            .as_ref()
            .is_none_or(|workspace| workspace.active().unwrap_or(false));
        if (window.hid || window.card == card) && !window.asleep && shown {
            // A window that closed meanwhile has nothing to show.
            let _ = window.window.set("visible", true);
        }
        window.hid = false;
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
    tear_down(host, open);
}

/// Takes the overview away at once: the windows it hid are shown again, and its nodes, grab, listener and timer go.
fn tear_down(host: &Host, open: Open) {
    for subscription in [open.grab, open.listening, open.landing].into_iter().flatten() {
        let _ = subscription.unsubscribe();
    }
    for window in &open.windows {
        if window.hid {
            let _ = window.window.set("visible", true);
        }
        if let Err(error) = window.holder.destroy() {
            host.log_at(LogLevel::Debug, &format!("overview: a window's picture: {error}"));
        }
    }
    if let Err(error) = open.backdrop.destroy() {
        host.log_at(LogLevel::Debug, &format!("overview: the backdrop: {error}"));
    }
}
