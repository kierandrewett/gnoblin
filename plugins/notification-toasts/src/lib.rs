//! Bundled plugin `notification-toasts`: serves `org.freedesktop.Notifications` (with `notifications.server "auto"`, the default,
//! nothing else does) and shows each notification that comes in a toast.
//!
//! A toast is a card in the first output's top-right corner, over the windows: it fades in, holds for four seconds, fades out
//! and goes. Toasts that are up at once stack downwards. Gnoblin draws no UI: the plugin renders the card with iced (the
//! tiny-skia renderer, on the CPU) into a `buffer` node, whose `label` is the toast's text.
//!
//! To learn from: the notifications service (`Notifications::serve_with`) and cards that fade in, hold and fade out.
//!
//! A refusal, such as another daemon already holding the name, is logged and leaves the plugin running. Turn it off with
//! `notification-toasts false` in `config.kdl`.

mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::Gnoblin;
use gnoblin::host::{Node, NodeId};
use gnoblin::services::notifications::{Notifications, ServerOptions};
use gnoblin::services::prelude::ObjectsServicesExt as _;
use iced_core::alignment::Vertical;
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{container, text};

use picture::Painter;

const WIDTH: f64 = 320.0;
const HEIGHT: f64 = 64.0;
/// The gap between the card and the screen's right edge, plus the card's width.
const RIGHT_INSET: f64 = 340.0;
/// The distance from the top of the screen, below a bar.
const TOP: f64 = 44.0;
/// The gap between two toasts that are up at once.
const GAP: f64 = 8.0;

const FADE_IN_S: f64 = 0.12;
const HOLD_MS: u32 = 4000;
const FADE_OUT_MS: u32 = 300;

const FILL: Color = Color::from_rgb8(0x45, 0x47, 0x5a);
const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
/// The corner radius while `appearance.radius` sets none.
const RADIUS: f64 = 10.0;

/// The `appearance` object's accent (none while it sets none: the card has no edge) and corner radius (else [`RADIUS`]).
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

/// What the plugin keeps: the painter and the toasts that are up, top to bottom.
struct Toasts {
    painter: Painter,
    up: Vec<NodeId>,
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

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let toasts = Rc::new(RefCell::new(Toasts {
        painter: Painter::new(),
        up: Vec::new(),
    }));
    let notifications = Notifications::get(&g.objects()?.services()?)?;
    notifications
        .on_added(move |g, notification| {
            let text = toast_text(
                &notification.app_name().unwrap_or_default(),
                &notification.summary().unwrap_or_default(),
                &notification.body().unwrap_or_default(),
            );
            if let Err(error) = show(&toasts, g, &text) {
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

/// The card: the message on the toast's fill, edged with the accent when there is one.
fn view(message: &str, look: Look) -> Element<'static, (), Theme, Renderer> {
    container(text(message.to_owned()).size(13).color(TEXT))
        .padding(14)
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

/// Shows `message` in a toast that fades in, holds, fades out and goes.
fn show(toasts: &Rc<RefCell<Toasts>>, g: &Gnoblin, message: &str) -> gnoblin::Result<()> {
    let host = g.host();
    let look = Look::of(g);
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
        .unwrap_or((0.0, 0.0, RIGHT_INSET));
    let below = toasts.borrow().up.len() as f64;
    let node = host.create_node("buffer")?;
    node.set("name", "toast")?;
    node.set("label", message)?;
    node.set("x", sx + sw - RIGHT_INSET)?;
    node.set("y", sy + TOP + below * (HEIGHT + GAP))?;
    node.set("width", WIDTH)?;
    node.set("height", HEIGHT)?;
    node.set("corner_radius", look.radius)?;
    node.set("input", false)?;
    node.set("opacity", 0.0)?;
    host.insert_on_top(&node)?;
    let scale = node.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    {
        let mut held = toasts.borrow_mut();
        held.painter.paint(&node, view(message, look), WIDTH, HEIGHT, scale)?;
        held.up.push(node.id());
    }
    node.set_animated("opacity", 1.0, FADE_IN_S)?;
    let id = node.id();
    let toasts = Rc::clone(toasts);
    host.after(HOLD_MS, move |host| -> gnoblin::Result<()> {
        let node: Node = host.node(id);
        node.set_animated("opacity", 0.0, f64::from(FADE_OUT_MS) / 1000.0)?;
        let toasts = Rc::clone(&toasts);
        host.after(FADE_OUT_MS, move |host| {
            toasts.borrow_mut().up.retain(|held| *held != id);
            host.node(id).destroy()
        })?;
        Ok(())
    })?;
    Ok(())
}
