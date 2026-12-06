//! Bundled plugin `alerts`: the alert over a window that stopped answering, with Wait and Force quit.
//!
//! The compositor pings every client and marks a window that misses pings for longer than
//! `window-management.check-alive-timeout` `unresponsive`. The alert opens over it with Wait and Force quit; Force quit takes
//! a press only after half a second, so a click meant for the window does not kill it. Wait (or Escape) leaves the window
//! alone and no alert opens for it again until it has answered a ping; Force quit kills its process. The alert closes by
//! itself when the window answers again or goes, and none opens while the session is locked.
//!
//! Gnoblin draws no UI: the plugin renders the alert with iced (the tiny-skia renderer, on the CPU) into `buffer` nodes: the
//! card, whose `label` is its heading, and a buffer per button, whose `label` is the button's text.
//!
//! To learn from: a card and buttons drawn with iced into `buffer` nodes, and the presses those nodes receive.
//!
//! Turn it off with `alerts false` in `config.kdl`.

mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::Gnoblin;
use gnoblin::host::{Host, Node, NodeEvent, NodeId, Subscription};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{column, container, text};

use picture::Painter;

/// How long after the alert opens Force quit takes a press, in milliseconds.
const ARM_MS: u32 = 500;

const WIDTH: f64 = 480.0;
const PAD: f64 = 20.0;
const GAP: f64 = 10.0;
const TEXT_HEIGHT: f64 = 66.0;
const BUTTON_HEIGHT: f64 = 44.0;
const HEIGHT: f64 = PAD + TEXT_HEIGHT + GAP + BUTTON_HEIGHT + PAD;
const BUTTON_WIDTH: f64 = (WIDTH - 2.0 * PAD - GAP) / 2.0;

const CARD: Color = Color::from_rgb8(0x1e, 0x1e, 0x2e);
const LINE: Color = Color::from_rgb8(0x45, 0x47, 0x5a);
const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const QUIET: Color = Color::from_rgb8(0xa6, 0xad, 0xc8);
const BUTTON: Color = Color::from_rgb8(0x31, 0x32, 0x44);
const PICKED: Color = Color::from_rgb8(0x89, 0xb4, 0xfa);
const PICKED_TEXT: Color = Color::from_rgb8(0x11, 0x11, 0x1b);
const OFF: Color = Color::from_rgb8(0x6c, 0x70, 0x86);

/// The evdev code of the left button.
const BTN_LEFT: u64 = 0x110;

/// The two choices, in the order of the buttons.
const CHOICES: [&str; 2] = ["Wait", "Force quit"];

/// One open alert.
struct Alert {
    window: NodeId,
    layer: Node,
    buttons: [Node; 2],
    picked: usize,
    armed: bool,
    before: Option<Node>,
    listening: Vec<Subscription>,
}

/// What the plugin keeps.
struct Alerts {
    painter: Painter,
    open: Vec<Alert>,
    /// Windows whose user chose: no alert for them until they answered a ping.
    waited: Vec<NodeId>,
}

type Shared = Rc<RefCell<Alerts>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let shared: Shared = Rc::new(RefCell::new(Alerts {
        painter: Painter::new(),
        open: Vec::new(),
        waited: Vec::new(),
    }));
    {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("window", "unresponsive", move |host, node, _| {
            look(&shared, host, node.id())
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_node_destroyed("window", move |host, node| {
            let id = node.id();
            shared.borrow_mut().waited.retain(|held| *held != id);
            end(&shared, host, id, false)
        })?;
    }
    for property in ["engaged", "state"] {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("lock", property, move |host, _, _| {
            if locked(host) {
                let open: Vec<NodeId> = shared.borrow().open.iter().map(|alert| alert.window).collect();
                for window in open {
                    end(&shared, host, window, false)?;
                }
            }
            Ok::<(), gnoblin::Fail>(())
        })?;
    }
    for window in host.windows()? {
        look(&shared, host, window.id())?;
    }
    Ok(())
}

/// Whether the session is locked.
fn locked(host: &Host) -> bool {
    host.root()
        .and_then(|root| root.children())
        .unwrap_or_default()
        .into_iter()
        .filter(|node| node.class_name().is_ok_and(|class| class == "lock"))
        .any(|lock| {
            lock.get_bool("engaged").unwrap_or(false) || lock.get_text("state").is_ok_and(|state| state != "not-locked")
        })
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

/// Text from a peer is for display only: no control characters, and no more than `max` characters.
fn clean_text(text: &str, max: usize) -> String {
    let plain: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if plain.chars().count() > max {
        let mut cut: String = plain.chars().take(max).collect();
        cut.push('\u{2026}');
        cut
    } else {
        plain
    }
}

/// Opens or closes the alert of the window `id` from its `unresponsive`.
fn look(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    let Ok(window) = host.window(id) else {
        return Ok(());
    };
    let unresponsive = window.is_alive() && window.is_unresponsive()?;
    if !unresponsive {
        shared.borrow_mut().waited.retain(|held| *held != id);
        return end(shared, host, id, false);
    }
    let skip = {
        let alerts = shared.borrow();
        alerts.waited.contains(&id) || alerts.open.iter().any(|alert| alert.window == id)
    };
    if skip || locked(host) {
        return Ok(());
    }
    open(shared, host, id)
}

/// Opens the alert over the window `id`'s output.
fn open(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    let window = host.window(id)?;
    let name = clean_text(&window.title()?, 60);
    let name = if name.is_empty() {
        "This application".to_owned()
    } else {
        name
    };
    let heading = clean_text(&format!("{name} is not responding"), 80);
    let geometry = window.geometry()?;
    let (cx, cy) = (geometry.x + geometry.width / 2.0, geometry.y + geometry.height / 2.0);
    let screen = host
        .outputs()?
        .into_iter()
        .find_map(|output| {
            let (x, y) = (output.get_f64("x").ok()?, output.get_f64("y").ok()?);
            let (w, h) = (output.get_f64("width").ok()?, output.get_f64("height").ok()?);
            (cx >= x && cy >= y && cx < x + w && cy < y + h).then_some((x, y, w, h))
        })
        .or_else(|| {
            let output = host.outputs().ok()?.into_iter().next()?;
            Some((
                output.get_f64("x").ok()?,
                output.get_f64("y").ok()?,
                output.get_f64("width").ok()?,
                output.get_f64("height").ok()?,
            ))
        });
    let Some((sx, sy, sw, sh)) = screen else {
        return Ok(());
    };
    let layer = host.create_node("node")?;
    layer.set("name", "not-responding-alert")?;
    layer.set("input_mode", "capture")?;
    layer.set("x", sx)?;
    layer.set("y", sy)?;
    layer.set("width", sw)?;
    layer.set("height", sh)?;
    layer.set("secure", window.get_bool("secure").unwrap_or(false))?;
    host.insert_on_top(&layer)?;
    let card = host.create_node("buffer")?;
    card.set("name", "alert-card")?;
    card.set("label", heading.as_str())?;
    card.set("x", ((sw - WIDTH) / 2.0).round())?;
    card.set("y", ((sh - HEIGHT) / 2.0).round())?;
    card.set("width", WIDTH)?;
    card.set("height", HEIGHT)?;
    card.insert_into(&layer, None)?;
    let mut listening = Vec::new();
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&layer, move |host, event| on_key(&shared, host, id, event))?);
    }
    let mut buttons = Vec::new();
    for (index, choice) in CHOICES.iter().enumerate() {
        let button = host.create_node("buffer")?;
        button.set("name", "alert-button")?;
        button.set("label", *choice)?;
        button.set("x", PAD + index as f64 * (BUTTON_WIDTH + GAP))?;
        button.set("y", PAD + TEXT_HEIGHT + GAP)?;
        button.set("width", BUTTON_WIDTH)?;
        button.set("height", BUTTON_HEIGHT)?;
        button.insert_into(&card, None)?;
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&button, move |host, event| {
            if event.kind == "release" && event.button == BTN_LEFT {
                choose(&shared, host, id, index)
            } else {
                Ok(())
            }
        })?);
        buttons.push(button);
    }
    let Ok(buttons) = <[Node; 2]>::try_from(buttons) else {
        return Ok(());
    };
    let before = seat(host).and_then(|seat| seat.get_node("focus").ok().flatten());
    let scale = card.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    {
        let mut alerts = shared.borrow_mut();
        alerts.painter.paint(&card, card_view(heading), WIDTH, HEIGHT, scale)?;
        alerts.open.push(Alert {
            window: id,
            layer: layer.clone(),
            buttons,
            picked: 0,
            armed: false,
            before,
            listening,
        });
    }
    draw_buttons(shared, id)?;
    if let Some(seat) = seat(host) {
        seat.set("focus", layer.id())?;
    }
    {
        let shared = Rc::clone(shared);
        host.after(ARM_MS, move |_| {
            let armed = {
                let mut alerts = shared.borrow_mut();
                match alerts.open.iter_mut().find(|alert| alert.window == id) {
                    Some(alert) => {
                        alert.armed = true;
                        true
                    }
                    None => false,
                }
            };
            if armed { draw_buttons(&shared, id) } else { Ok(()) }
        })?;
    }
    host.log(&format!("alerts: window {} is not responding", id.0));
    Ok(())
}

/// The card: the heading and the two lines under it.
fn card_view(heading: String) -> Element<'static, (), Theme, Renderer> {
    container(
        column![
            text(heading).size(17).color(TEXT),
            text("You can wait for it, or force it to quit.").size(14).color(TEXT),
            text("Anything it has not saved will be lost.").size(14).color(QUIET),
        ]
        .spacing(4),
    )
    .padding(PAD as u16)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(|_| container::Style {
        background: Some(Background::Color(CARD)),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// A button: picked by the keyboard, or not; Force quit is dimmed until it is armed.
fn button_view(label: &'static str, picked: bool, enabled: bool) -> Element<'static, (), Theme, Renderer> {
    let (fill, color) = match (picked, enabled) {
        (_, false) => (BUTTON, OFF),
        (true, true) => (PICKED, PICKED_TEXT),
        (false, true) => (BUTTON, TEXT),
    };
    container(text(label).size(14).color(color))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                radius: 8.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// Draws the two buttons of the alert of `window`.
fn draw_buttons(shared: &Shared, window: NodeId) -> gnoblin::Result<()> {
    let mut alerts = shared.borrow_mut();
    let alerts = &mut *alerts;
    let Some(alert) = alerts.open.iter().find(|alert| alert.window == window) else {
        return Ok(());
    };
    for (index, button) in alert.buttons.iter().enumerate() {
        let scale = button.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
        let enabled = index == 0 || alert.armed;
        alerts.painter.paint(
            button,
            button_view(CHOICES[index], alert.picked == index, enabled),
            BUTTON_WIDTH,
            BUTTON_HEIGHT,
            scale,
        )?;
    }
    Ok(())
}

/// The keyboard on the alert: Escape waits, Tab and the arrows move between the buttons, Return presses the picked one.
fn on_key(shared: &Shared, host: &Host, window: NodeId, event: &NodeEvent) -> gnoblin::Result<()> {
    if event.kind != "key" || !event.pressed {
        return Ok(());
    }
    let picked = {
        let alerts = shared.borrow();
        let Some(alert) = alerts.open.iter().find(|alert| alert.window == window) else {
            return Ok(());
        };
        alert.picked
    };
    match event.key.as_str() {
        "Escape" => choose(shared, host, window, 0),
        "Tab" | "ISO_Left_Tab" | "Left" | "Right" => {
            if let Some(alert) = shared.borrow_mut().open.iter_mut().find(|alert| alert.window == window) {
                alert.picked = (picked + 1) % 2;
            }
            draw_buttons(shared, window)
        }
        "Return" | "KP_Enter" | "space" => choose(shared, host, window, picked),
        _ => Ok(()),
    }
}

/// The user chose: Wait (0) or Force quit (1), which only an armed alert takes.
fn choose(shared: &Shared, host: &Host, window: NodeId, index: usize) -> gnoblin::Result<()> {
    let armed = shared
        .borrow()
        .open
        .iter()
        .find(|alert| alert.window == window)
        .is_some_and(|alert| alert.armed);
    if index == 1 && !armed {
        return Ok(());
    }
    {
        let mut alerts = shared.borrow_mut();
        if !alerts.waited.contains(&window) {
            alerts.waited.push(window);
        }
    }
    end(shared, host, window, index == 1)
}

/// Closes the alert of `window`, gives the keyboard back and, for Force quit, kills the window's process.
fn end(shared: &Shared, host: &Host, window: NodeId, kill: bool) -> gnoblin::Result<()> {
    let alert = {
        let mut alerts = shared.borrow_mut();
        let Some(at) = alerts.open.iter().position(|alert| alert.window == window) else {
            return Ok(());
        };
        alerts.open.remove(at)
    };
    for subscription in alert.listening {
        let _ = subscription.unsubscribe();
    }
    let _ = alert.layer.destroy();
    if let Some(seat) = seat(host) {
        let back = alert.before.filter(Node::is_alive).map_or(NodeId(0), |node| node.id());
        let _ = seat.set("focus", back);
    }
    if kill && let Ok(window) = host.window(window) {
        window.kill()?;
    }
    Ok(())
}
