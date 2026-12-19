//! Bundled plugin `launcher`: Super+space opens a command entry over the windows; Return starts what was typed.
//!
//! Return runs the command and closes the entry, Escape closes it without running anything, and a blank text runs nothing.
//! The keyboard goes back to whatever had it when the entry opened. Pressed while the entry is open, Super+space gives the
//! entry the keyboard again.
//!
//! Gnoblin draws no UI: the plugin renders the entry with iced (the tiny-skia renderer, on the CPU) into a `buffer` node,
//! whose `label` is the text typed so far.
//!
//! To learn from: a text entry that takes the keyboard and gives it back, drawn into a `buffer` node, opened by a seat binding.
//!
//! Turn it off with `launcher false` in `config.kdl`.

mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::tree::{Node, NodeEvent, NodeId};
use gnoblin::{Gnoblin, Host, Subscription};
use iced_core::alignment::Vertical;
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{container, text};

use picture::Painter;

/// The key that opens the launcher.
const OPEN_KEY: &str = "Super+space";

const WIDTH: f64 = 600.0;
const HEIGHT: f64 = 48.0;
/// The distance from the top of the screen to the entry.
const TOP: f64 = 200.0;

const FILL: Color = Color::from_rgb8(0x31, 0x32, 0x44);
const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const HINT: Color = Color::from_rgb8(0x6c, 0x70, 0x86);
/// The corner radius while `appearance.radius` sets none.
const RADIUS: f64 = 12.0;

/// The `appearance` object's accent (none while it sets none: the entry has no ring) and corner radius (else [`RADIUS`]).
#[derive(Clone, Copy)]
struct Look {
    accent: Option<Color>,
    radius: f64,
}

impl Look {
    fn of(g: &Gnoblin) -> Look {
        let appearance = g.appearance().ok();
        let accent = appearance
            .as_ref()
            .and_then(|appearance| appearance.accent_colour().ok())
            .and_then(|colour| hex(&colour));
        let radius = appearance
            .and_then(|appearance| appearance.corner_radius().ok())
            .filter(|radius| *radius >= 0.0)
            .unwrap_or(RADIUS);
        Look { accent, radius }
    }
}

/// The colour `#rrggbb` spells, as `accent_colour` writes it.
fn hex(text: &str) -> Option<Color> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some(Color::from_rgb8(red, green, blue))
}

/// The open command entry.
struct CommandEntry {
    node: Node,
    typed: String,
    before: Option<Node>,
    listening: Option<Subscription>,
}

/// What the plugin keeps.
struct Launcher {
    g: Gnoblin,
    painter: Painter,
    open: Option<CommandEntry>,
}

type Shared = Rc<RefCell<Launcher>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::new(RefCell::new(Launcher {
        g: g.clone(),
        painter: Painter::new(),
        open: None,
    }));
    g.input()?.primary()?.bind_with(
        OPEN_KEY,
        Some(move |g: &Gnoblin, _event| {
            open(&shared, g.host())?;
            Ok(true)
        }),
        None,
    )?;
    Ok(())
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

/// Opens the entry in the middle of the first output's width and gives it the keyboard; an open one gets the keyboard again.
fn open(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let open = shared.borrow().open.as_ref().map(|entry| entry.node.clone());
    if let Some(node) = open {
        if let Some(seat) = seat(host) {
            seat.set("focus", node.id())?;
        }
        return Ok(());
    }
    let (sx, sy, sw) = host
        .outputs()?
        .into_iter()
        .next()
        .and_then(|output| {
            Some((
                output.get_f64("x").ok()?,
                output.get_f64("y").ok()?,
                output.get_f64("width").ok()?,
            ))
        })
        .unwrap_or((0.0, 0.0, 1200.0));
    let node = host.create_node("buffer")?;
    node.set("name", "launcher")?;
    node.set("label", "")?;
    node.set("x", sx + (sw / 2.0).floor() - WIDTH / 2.0)?;
    node.set("y", sy + TOP)?;
    node.set("width", WIDTH)?;
    node.set("height", HEIGHT)?;
    host.insert_on_top(&node)?;
    let listening = {
        let shared = Rc::clone(shared);
        host.on_node_event(&node, move |host, event| on_key(&shared, host, event))?
    };
    let before = seat(host).and_then(|seat| seat.get_node("focus").ok().flatten());
    shared.borrow_mut().open = Some(CommandEntry {
        node: node.clone(),
        typed: String::new(),
        before,
        listening: Some(listening),
    });
    draw(shared)?;
    if let Some(seat) = seat(host) {
        seat.set("focus", node.id())?;
    }
    Ok(())
}

/// Draws the entry with what was typed and the caret.
fn draw(shared: &Shared) -> gnoblin::Result<()> {
    let mut launcher = shared.borrow_mut();
    let launcher = &mut *launcher;
    let Some(entry) = launcher.open.as_ref() else {
        return Ok(());
    };
    let scale = entry.node.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    let look = Look::of(&launcher.g);
    entry.node.set("label", entry.typed.as_str())?;
    entry.node.set("corner_radius", look.radius)?;
    launcher
        .painter
        .paint(&entry.node, view(&entry.typed, look), WIDTH, HEIGHT, scale)
}

/// The entry: the typed text with a caret, or a hint while it is empty; with an accent, a ring of it around the entry.
fn view(typed: &str, look: Look) -> Element<'static, (), Theme, Renderer> {
    let shown = if typed.is_empty() {
        text("Run a command\u{2026}").size(18).color(HINT)
    } else {
        text(format!("{typed}\u{258f}")).size(18).color(TEXT)
    };
    container(shown)
        .padding([0, 16])
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(FILL)),
            border: Border {
                color: look.accent.unwrap_or(Color::TRANSPARENT),
                width: if look.accent.is_some() { 2.0 } else { 0.0 },
                radius: (look.radius as f32).into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// A key while the entry has the keyboard.
fn on_key(shared: &Shared, host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    if event.kind != "key" || !event.pressed {
        return Ok(());
    }
    match event.key.as_str() {
        "Escape" => {
            close(shared, host);
            Ok(())
        }
        "Return" | "KP_Enter" => submit(shared, host),
        "BackSpace" => {
            if let Some(entry) = shared.borrow_mut().open.as_mut() {
                entry.typed.pop();
            }
            draw(shared)
        }
        _ => {
            let typed: String = event.text.chars().filter(|c| !c.is_control()).collect();
            if typed.is_empty() {
                return Ok(());
            }
            if let Some(entry) = shared.borrow_mut().open.as_mut() {
                entry.typed.push_str(&typed);
            }
            draw(shared)
        }
    }
}

/// Return: a text that is not blank is started as a program, and the entry closes. A program that cannot be started is logged.
fn submit(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let (g, typed) = {
        let launcher = shared.borrow();
        let Some(entry) = launcher.open.as_ref() else {
            return Ok(());
        };
        (launcher.g.clone(), entry.typed.clone())
    };
    if !typed.trim().is_empty()
        && let Err(error) = g.spawn([typed.as_str()])
    {
        g.log(&format!("launcher: {typed} could not be started: {error}"));
    }
    close(shared, host);
    Ok(())
}

/// Closes the entry and gives the keyboard back to what had it, unless something else took it meanwhile.
fn close(shared: &Shared, host: &Host) {
    let Some(entry) = shared.borrow_mut().open.take() else {
        return;
    };
    if let Some(listening) = entry.listening {
        let _ = listening.unsubscribe();
    }
    let seat = seat(host);
    let had_keyboard = seat
        .as_ref()
        .and_then(|seat| seat.get_node("focus").ok().flatten())
        .is_some_and(|focus| focus.id() == entry.node.id());
    let _ = entry.node.destroy();
    if had_keyboard && let Some(seat) = seat {
        // The node that had the keyboard gets it back; one that went leaves it with nobody (the nil node).
        let back = entry.before.filter(Node::is_alive).map_or(NodeId(0), |node| node.id());
        let _ = seat.set("focus", back);
    }
}
