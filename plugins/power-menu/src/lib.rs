//! Bundled plugin `power-menu`: a menu to log out, lock, suspend, restart or power off. Super+Shift+E opens it, and so does
//! its export, which a shortcut calls (`call "power-menu::open"`) or `gnoblinctl plugin call power-menu::open` does. It opens the
//! menu on the output with the focused window (else the first), dims that output and takes the keyboard. Up, Down and Tab move
//! between the rows, Return or a click picks one, and Escape or a click outside the card closes the menu and gives the keyboard
//! back. Lock acts at once. Every other row asks first ("Power off now?") with Cancel and the action, the keyboard on Cancel, so
//! no single key ends the session or stops the machine. Yes calls the session's own verbs: `logout` ends the session, `suspend`
//! locks and suspends through logind, `reboot` and `poweroff` go to logind. A refused call is logged with its code. Called while
//! the menu is open, the export gives it the keyboard again. Nothing opens while the session is locked.
//!
//! Gnoblin draws no UI: the plugin renders the card and its rows with iced (the tiny-skia renderer, on the CPU) into `buffer`
//! nodes, whose `label` is their text, in the `overlay` band so the menu covers every bar.
//!
//! Turn it off with `power-menu false` in `config.kdl`.

mod menu;
mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::tree::{Node, NodeEvent, NodeId, Pixels};
use gnoblin::{Gnoblin, Host, LockState, LogLevel, Subscription, Val};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{column, container, text};

use menu::{Action, Answer, Input, Outcome, Stage};
use picture::Painter;

/// The name the menu's export is called by.
const OPEN_EXPORT: &str = "power-menu::open";

/// The key that opens the menu.
const OPEN_KEY: &str = "Super+Shift+E";

const WIDTH: f64 = 340.0;
const PAD: f64 = 14.0;
const GAP: f64 = 4.0;
const TITLE_HEIGHT: f64 = 30.0;
const ROW_HEIGHT: f64 = 40.0;
const QUESTION_HEIGHT: f64 = 62.0;
const BUTTON_GAP: f64 = 10.0;
const BUTTON_HEIGHT: f64 = 40.0;
const BUTTON_WIDTH: f64 = (WIDTH - 2.0 * PAD - BUTTON_GAP) / 2.0;
/// The corner radius of the card while `appearance.radius` sets none; a row's and a button's is two thirds of the card's.
const RADIUS: f64 = 12.0;

const CARD: Color = Color::from_rgb8(0x1e, 0x1e, 0x2e);
const LINE: Color = Color::from_rgb8(0x45, 0x47, 0x5a);
const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const QUIET: Color = Color::from_rgb8(0xa6, 0xad, 0xc8);
const BUTTON: Color = Color::from_rgb8(0x31, 0x32, 0x44);
/// The accent while `appearance.accent` sets none: the picked row and button.
const ACCENT: Color = Color::from_rgb8(0x35, 0x84, 0xe4);

/// The dim over the output behind the card: black at 45%, premultiplied.
const DIM: [u8; 4] = [0, 0, 0, 115];

/// The evdev code of the left button.
const BTN_LEFT: u64 = 0x110;

/// The open menu.
struct Open {
    /// The node over the output that holds the keyboard and the dim.
    layer: Node,
    /// The card, remade for each stage with its rows or buttons.
    card: Node,
    stage: Stage,
    /// The node that had the keyboard before the menu opened.
    before: Option<Node>,
    /// The output's size, which the card is centred in.
    size: (f64, f64),
    /// The listeners of the layer and the dim, for the life of the menu.
    listening: Vec<Subscription>,
    /// The listeners of the card's rows or buttons, for the life of the stage.
    card_listening: Vec<Subscription>,
}

/// What the plugin keeps.
struct PowerMenu {
    g: Gnoblin,
    painter: Painter,
    open: Option<Open>,
}

type Shared = Rc<RefCell<PowerMenu>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::new(RefCell::new(PowerMenu {
        g: g.clone(),
        painter: Painter::new(),
        open: None,
    }));
    {
        let appearance = g.appearance()?;
        let shared = Rc::clone(&shared);
        appearance
            .on_accent_colour_changed(move |g, _| repaint(&shared, g.host()))?
            .keep();
    }
    {
        let appearance = g.appearance()?;
        let shared = Rc::clone(&shared);
        appearance
            .on_corner_radius_changed(move |g, _| repaint(&shared, g.host()))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.input()?.primary()?.bind_with(
            OPEN_KEY,
            Some(move |g: &Gnoblin, _event| {
                open(&shared, g.host())?;
                Ok(true)
            }),
            None,
        )?;
    }
    let host = g.host().clone();
    g.host().export(OPEN_EXPORT, move |_args| {
        open(&shared, &host).map_err(|error| gnoblin::Fail::err(format!("the power menu could not open: {error}")))?;
        Ok(Val::None)
    })?;
    Ok(())
}

/// The accent, the text on it and the card's corner radius: the `appearance` object's, else the menu's own.
#[derive(Clone, Copy)]
struct Look {
    accent: Color,
    on_accent: Color,
    radius: f64,
}

impl Look {
    fn of(g: &Gnoblin) -> Look {
        let appearance = g.appearance().ok();
        let accent = appearance
            .as_ref()
            .and_then(|appearance| appearance.accent_colour().ok())
            .and_then(|colour| hex(&colour))
            .unwrap_or(ACCENT);
        let radius = appearance
            .and_then(|appearance| appearance.corner_radius().ok())
            .filter(|radius| *radius >= 0.0)
            .unwrap_or(RADIUS);
        Look {
            accent,
            on_accent: on(accent),
            radius,
        }
    }

    /// The corner radius of a row or a button.
    fn inner_radius(self) -> f32 {
        (self.radius * 2.0 / 3.0) as f32
    }
}

/// The colour `#rrggbb` spells, as `accent_colour` writes it.
fn hex(text: &str) -> Option<Color> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some(Color::from_rgb8(red, green, blue))
}

/// The text colour that reads on `fill`: black on a light colour, white on a dark one.
fn on(fill: Color) -> Color {
    let luminance = 0.2126 * fill.r + 0.7152 * fill.g + 0.0722 * fill.b;
    if luminance > 0.6 { Color::BLACK } else { Color::WHITE }
}

/// Draws the open menu again with what the `appearance` object says now.
fn repaint(shared: &Shared, host: &Host) {
    if shared.borrow().open.is_some()
        && let Err(error) = show(shared, host)
    {
        host.log_at(
            LogLevel::Warn,
            &format!("power-menu: the menu was not drawn again: {error}"),
        );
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

/// Whether the session is locked, or locking.
fn locked(g: &Gnoblin) -> bool {
    g.session()
        .ok()
        .and_then(|session| session.status().ok().flatten())
        .is_some_and(|status| status.lock_state.is_some_and(|state| state != LockState::Unlocked))
}

/// The place and size of the output with the focused window, else of the first output.
fn output_rect(host: &Host) -> gnoblin::Result<Option<(f64, f64, f64, f64)>> {
    let rect = |output: &Node| -> Option<(f64, f64, f64, f64)> {
        Some((
            output.get_f64("x").ok()?,
            output.get_f64("y").ok()?,
            output.get_f64("width").ok()?,
            output.get_f64("height").ok()?,
        ))
    };
    let outputs = host.outputs()?;
    let focused = host
        .windows()?
        .into_iter()
        .find(|window| window.is_focused().unwrap_or(false))
        .and_then(|window| window.geometry().ok());
    let under_focus = focused.and_then(|geometry| {
        let (cx, cy) = (geometry.x + geometry.width / 2.0, geometry.y + geometry.height / 2.0);
        outputs
            .iter()
            .filter_map(|output| rect(output))
            .find(|(x, y, w, h)| cx >= *x && cy >= *y && cx < x + w && cy < y + h)
    });
    Ok(under_focus.or_else(|| outputs.first().and_then(|output| rect(output))))
}

/// Opens the menu, or gives an open one the keyboard again.
fn open(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let layer = shared.borrow().open.as_ref().map(|open| open.layer.clone());
    if let Some(layer) = layer {
        if let Some(seat) = seat(host) {
            seat.set("focus", layer.id())?;
        }
        return Ok(());
    }
    let g = shared.borrow().g.clone();
    if locked(&g) {
        return Ok(());
    }
    let Some((sx, sy, sw, sh)) = output_rect(host)? else {
        return Ok(());
    };
    let layer = host.create_node("node")?;
    layer.set("name", "power-menu")?;
    layer.set("band", "overlay")?;
    layer.set("input_mode", "capture")?;
    layer.set("x", sx)?;
    layer.set("y", sy)?;
    layer.set("width", sw)?;
    layer.set("height", sh)?;
    host.insert_on_top(&layer)?;
    let dim = host.create_node("buffer")?;
    dim.set("name", "power-menu-dim")?;
    dim.set("width", sw)?;
    dim.set("height", sh)?;
    dim.set_pixels(&Pixels {
        width: 1,
        height: 1,
        rows: &DIM,
        damage: &[],
    })?;
    dim.insert_into(&layer, None)?;
    let mut listening = Vec::new();
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&layer, move |host, event| on_key(&shared, host, event))?);
    }
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&dim, move |host, event| {
            if event.kind == "release" && event.button == BTN_LEFT {
                apply(&shared, host, Input::Outside)
            } else {
                Ok(())
            }
        })?);
    }
    let before = seat(host).and_then(|seat| seat.get_node("focus").ok().flatten());
    let card = host.create_node("buffer")?;
    shared.borrow_mut().open = Some(Open {
        layer: layer.clone(),
        card,
        stage: Stage::OPENED,
        before,
        size: (sw, sh),
        listening,
        card_listening: Vec::new(),
    });
    show(shared, host)?;
    if let Some(seat) = seat(host) {
        seat.set("focus", layer.id())?;
    }
    Ok(())
}

/// A key while the menu has the keyboard.
fn on_key(shared: &Shared, host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    if event.kind != "key" || !event.pressed {
        return Ok(());
    }
    match menu::key_input(&event.key) {
        Some(input) => apply(shared, host, input),
        None => Ok(()),
    }
}

/// Takes the menu where `input` leads: another stage, closed, or closed and acting.
fn apply(shared: &Shared, host: &Host, input: Input) -> gnoblin::Result<()> {
    let Some(stage) = shared.borrow().open.as_ref().map(|open| open.stage) else {
        return Ok(());
    };
    match menu::step(stage, input) {
        Outcome::Show(next) => {
            if let Some(open) = shared.borrow_mut().open.as_mut() {
                open.stage = next;
            }
            show(shared, host)
        }
        Outcome::Close => {
            close(shared, host);
            Ok(())
        }
        Outcome::Act(action) => {
            close(shared, host);
            act(shared, action);
            Ok(())
        }
    }
}

/// Asks the session to do `action`; a refusal is logged with its code.
fn act(shared: &Shared, action: Action) {
    let g = shared.borrow().g.clone();
    g.log(&format!("power-menu: {}", action.label()));
    let operation = g.session().and_then(|session| match action {
        Action::Logout => session.logout(),
        Action::Lock => session.lock(),
        Action::Suspend => session.suspend(),
        Action::Reboot => session.reboot(),
        Action::PowerOff => session.poweroff(),
    });
    let label = action.label();
    let caught = operation.and_then(|operation| {
        operation.catch(move |g, error, code| {
            g.log(&format!("power-menu: {label} was refused: {code}: {error}"));
            Ok(())
        })
    });
    if let Err(error) = caught {
        g.log(&format!("power-menu: {label} could not be asked for: {error}"));
    }
}

/// Makes the card of the menu's stage again: its rows, or its question and buttons.
fn show(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let (layer, stage, (sw, sh), card, old_card, old_listening) = {
        let mut state = shared.borrow_mut();
        let Some(open) = state.open.as_mut() else {
            return Ok(());
        };
        let fresh = host.create_node("buffer")?;
        (
            open.layer.clone(),
            open.stage,
            open.size,
            fresh.clone(),
            std::mem::replace(&mut open.card, fresh),
            std::mem::take(&mut open.card_listening),
        )
    };
    for subscription in old_listening {
        let _ = subscription.unsubscribe();
    }
    let _ = old_card.destroy();
    let look = Look::of(&shared.borrow().g);
    let height = card_height(stage);
    card.set("name", "power-menu-card")?;
    card.set("x", ((sw - WIDTH) / 2.0).round())?;
    card.set("y", ((sh - height) / 2.0).round())?;
    card.set("width", WIDTH)?;
    card.set("height", height)?;
    card.set("corner_radius", look.radius)?;
    card.insert_into(&layer, None)?;
    let scale = card.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    let mut listening = Vec::new();
    match stage {
        Stage::Choosing { picked } => {
            card.set("label", "Power")?;
            paint(shared, &card, card_view("Power", None, look), WIDTH, height, scale)?;
            for (index, action) in Action::ALL.into_iter().enumerate() {
                let row = child(
                    host,
                    &card,
                    action.label(),
                    PAD,
                    PAD + TITLE_HEIGHT + index as f64 * (ROW_HEIGHT + GAP),
                )?;
                row.set("width", WIDTH - 2.0 * PAD)?;
                row.set("height", ROW_HEIGHT)?;
                paint(
                    shared,
                    &row,
                    row_view(action.label(), action == picked, look),
                    WIDTH - 2.0 * PAD,
                    ROW_HEIGHT,
                    scale,
                )?;
                listening.push(clicked(shared, host, &row, Input::Row(action))?);
            }
        }
        Stage::Asking { action, picked } => {
            card.set("label", action.question())?;
            paint(
                shared,
                &card,
                card_view(action.question(), Some(action.consequence()), look),
                WIDTH,
                height,
                scale,
            )?;
            let top = PAD + QUESTION_HEIGHT;
            for (index, (answer, label)) in [(Answer::Cancel, "Cancel"), (Answer::Confirm, action.label())]
                .into_iter()
                .enumerate()
            {
                let button = child(
                    host,
                    &card,
                    label,
                    PAD + index as f64 * (BUTTON_WIDTH + BUTTON_GAP),
                    top,
                )?;
                button.set("width", BUTTON_WIDTH)?;
                button.set("height", BUTTON_HEIGHT)?;
                paint(
                    shared,
                    &button,
                    button_view(label, answer == picked, look),
                    BUTTON_WIDTH,
                    BUTTON_HEIGHT,
                    scale,
                )?;
                listening.push(clicked(shared, host, &button, Input::Button(answer))?);
            }
        }
    }
    if let Some(open) = shared.borrow_mut().open.as_mut() {
        open.card_listening = listening;
    }
    Ok(())
}

/// The card's height for `stage`.
fn card_height(stage: Stage) -> f64 {
    match stage {
        Stage::Choosing { .. } => {
            let rows = Action::ALL.len() as f64;
            PAD + TITLE_HEIGHT + rows * ROW_HEIGHT + (rows - 1.0) * GAP + PAD
        }
        Stage::Asking { .. } => PAD + QUESTION_HEIGHT + BUTTON_HEIGHT + PAD,
    }
}

/// A row or button of the card at `x`, `y`, labelled `label`.
fn child(host: &Host, card: &Node, label: &str, x: f64, y: f64) -> gnoblin::Result<Node> {
    let node = host.create_node("buffer")?;
    node.set("name", "power-menu-item")?;
    node.set("label", label)?;
    node.set("x", x)?;
    node.set("y", y)?;
    node.insert_into(card, None)?;
    Ok(node)
}

/// A left click on `node` is `input`.
fn clicked(shared: &Shared, host: &Host, node: &Node, input: Input) -> gnoblin::Result<Subscription> {
    let shared = Rc::clone(shared);
    let subscription = host.on_node_event(node, move |host, event| {
        if event.kind == "release" && event.button == BTN_LEFT {
            apply(&shared, host, input)
        } else {
            Ok(())
        }
    })?;
    Ok(subscription)
}

/// Renders `view` into `node`.
fn paint(
    shared: &Shared,
    node: &Node,
    view: Element<'static, (), Theme, Renderer>,
    width: f64,
    height: f64,
    scale: f64,
) -> gnoblin::Result<()> {
    shared.borrow_mut().painter.paint(node, view, width, height, scale)
}

/// The card: its title, or a question with what acting means under it.
fn card_view(
    title: &'static str,
    consequence: Option<&'static str>,
    look: Look,
) -> Element<'static, (), Theme, Renderer> {
    let heading = match consequence {
        Some(consequence) => column![
            text(title).size(17).color(TEXT),
            text(consequence).size(13).color(QUIET),
        ]
        .spacing(6),
        None => column![text(title).size(13).color(QUIET)],
    };
    container(heading)
        .padding([PAD as u16 - 2, PAD as u16 + 2])
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(CARD)),
            border: Border {
                color: LINE,
                width: 1.0,
                radius: (look.radius as f32).into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// A row of the list: the accent behind the one the keyboard is on.
fn row_view(label: &'static str, picked: bool, look: Look) -> Element<'static, (), Theme, Renderer> {
    let (fill, color) = if picked {
        (look.accent, look.on_accent)
    } else {
        (Color::TRANSPARENT, TEXT)
    };
    container(text(label).size(15).color(color))
        .padding([0, 12])
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                radius: look.inner_radius().into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// A button of the question: the accent behind the one the keyboard is on.
fn button_view(label: &'static str, picked: bool, look: Look) -> Element<'static, (), Theme, Renderer> {
    let (fill, color) = if picked {
        (look.accent, look.on_accent)
    } else {
        (BUTTON, TEXT)
    };
    container(text(label).size(14).color(color))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                radius: look.inner_radius().into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// Closes the menu and gives the keyboard back to what had it, unless something else took it meanwhile.
fn close(shared: &Shared, host: &Host) {
    let Some(open) = shared.borrow_mut().open.take() else {
        return;
    };
    for subscription in open.listening.into_iter().chain(open.card_listening) {
        let _ = subscription.unsubscribe();
    }
    let seat = seat(host);
    let had_keyboard = seat
        .as_ref()
        .and_then(|seat| seat.get_node("focus").ok().flatten())
        .is_some_and(|focus| focus.id() == open.layer.id());
    let _ = open.layer.destroy();
    if had_keyboard && let Some(seat) = seat {
        let back = open.before.filter(Node::is_alive).map_or(NodeId(0), |node| node.id());
        let _ = seat.set("focus", back);
    }
}
