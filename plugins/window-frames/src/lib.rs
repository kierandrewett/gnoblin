//! Bundled plugin `window-frames`: a titlebar and edge and corner resize handles on every window whose frame the compositor
//! leaves to the plugin (`decoration` `server`).
//!
//! Gnoblin draws no UI: this plugin renders its titlebar with iced (the tiny-skia renderer, on the CPU) and hands the pictures
//! to the compositor as `buffer` nodes under the window. The bar is one buffer (its `label` is the window's title) and each
//! window button is a buffer of its own (its `label` is the button's icon name), so a screen reader or a test finds them.
//!
//! - A press on the bar moves the window (std `WindowState.begin_move`); a double, middle or right click does what the seat's
//!   `double_click`, `middle_click` and `right_click` say (maximise, lower, minimise or the window menu).
//! - The buttons minimise, maximise and close; close fades the window out over 180 ms, then asks it to close, and fades it
//!   back in when it is still there 1.5 s later (a client that asks "save changes?").
//! - The eight handles round the window start a resize (std `WindowState.begin_resize`).
//! - The bar's height is the room the window's layout leaves above it (std `ClientState.inset`).
//!
//! Turn it off with `window-frames false` in `config.kdl`.

mod picture;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gnoblin::Gnoblin;
use gnoblin::host::{Host, Node, NodeEvent, NodeId, Subscription, Window};
use gnoblin::std::prelude::*;
use gnoblin::std::{ClientState, FrameInset, WindowState};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{container, text};

use picture::Painter;

/// The titlebar's height, in logical pixels: the room above the window's content.
const BAR_HEIGHT: f64 = 28.0;
/// How far outside a window's edges its resize handles reach, in logical pixels.
const RESIZE_REACH: f64 = 6.0;
/// The fade on close: out over 0.18 s, as the window shrinks to 0.92 of its size.
const CLOSE_FADE_MS: u32 = 180;
/// A window still there this long after it was asked to close comes back.
const CLOSE_RESTORE_MS: u32 = 1500;
/// The fade back in of a window that stayed open, in seconds.
const RESTORE_SECONDS: f64 = 0.12;
/// Two presses on the bar this close together are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How far the pointer goes from a press on the bar before the press becomes a move, in logical pixels.
const DRAG_THRESHOLD: f64 = 4.0;

/// The evdev codes of the pointer's buttons.
const BTN_LEFT: u64 = 0x110;
const BTN_RIGHT: u64 = 0x111;
const BTN_MIDDLE: u64 = 0x112;

const BAR_FOCUSED: Color = Color::from_rgb8(0x41, 0x45, 0x59);
const BAR_UNFOCUSED: Color = Color::from_rgb8(0x23, 0x26, 0x34);
const TITLE_COLOR: Color = Color::from_rgb8(0xc6, 0xd0, 0xf5);
const BUTTON_COLOR: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const BUTTON_HOVER: Color = Color::from_rgba8(0xcd, 0xd6, 0xf4, 0.18);

/// The window properties a frame follows.
const FOLLOWED: [&str; 9] = [
    "title",
    "focused",
    "fullscreen",
    "maximised",
    "tiled",
    "width",
    "height",
    "decoration",
    "minimised",
];

/// The window buttons, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Minimise,
    Maximise,
    Close,
}

impl Button {
    const ALL: [Button; 3] = [Button::Minimise, Button::Maximise, Button::Close];

    /// The icon theme's name for the button's icon: its `label`.
    fn icon(self) -> &'static str {
        match self {
            Button::Minimise => "window-minimize-symbolic",
            Button::Maximise => "window-maximize-symbolic",
            Button::Close => "window-close-symbolic",
        }
    }

    /// What the button shows.
    fn glyph(self) -> &'static str {
        match self {
            Button::Minimise => "\u{2013}",
            Button::Maximise => "\u{25a1}",
            Button::Close => "\u{2715}",
        }
    }
}

/// The handles round a window: where each sits, given the window's size.
#[derive(Clone, Copy)]
enum ResizeHandle {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeHandle {
    const ALL: [ResizeHandle; 8] = [
        ResizeHandle::Top,
        ResizeHandle::Bottom,
        ResizeHandle::Left,
        ResizeHandle::Right,
        ResizeHandle::TopLeft,
        ResizeHandle::TopRight,
        ResizeHandle::BottomLeft,
        ResizeHandle::BottomRight,
    ];

    /// The handle's rectangle in the window's coordinates: `top` is where the frame starts above the content.
    fn rect(self, width: f64, height: f64, top: f64) -> (f64, f64, f64, f64) {
        let reach = RESIZE_REACH;
        let tall = height - top;
        match self {
            ResizeHandle::Top => (0.0, top - reach, width, reach),
            ResizeHandle::Bottom => (0.0, height, width, reach),
            ResizeHandle::Left => (-reach, top, reach, tall),
            ResizeHandle::Right => (width, top, reach, tall),
            ResizeHandle::TopLeft => (-reach, top - reach, reach, reach),
            ResizeHandle::TopRight => (width, top - reach, reach, reach),
            ResizeHandle::BottomLeft => (-reach, height, reach, reach),
            ResizeHandle::BottomRight => (width, height, reach, reach),
        }
    }

    /// The cursor-spec name of the resize cursor the pointer shows over the handle.
    fn cursor(self) -> &'static str {
        match self {
            ResizeHandle::Top => "n-resize",
            ResizeHandle::Bottom => "s-resize",
            ResizeHandle::Left => "w-resize",
            ResizeHandle::Right => "e-resize",
            ResizeHandle::TopLeft => "nw-resize",
            ResizeHandle::TopRight => "ne-resize",
            ResizeHandle::BottomLeft => "sw-resize",
            ResizeHandle::BottomRight => "se-resize",
        }
    }
}

/// What the bar shows: it is drawn again only when this changes.
#[derive(Clone, PartialEq)]
struct BarLook {
    title: String,
    focused: bool,
    width: f64,
    scale: f64,
}

/// The scale and hover a button was last drawn with.
type Drawn = Option<(f64, bool)>;

/// One window's frame.
struct WindowFrame {
    bar: Node,
    /// Each button, its node, and how it was last drawn.
    buttons: Vec<(Button, Node, Drawn)>,
    /// The button the pointer is over.
    hovered: Option<Button>,
    handles: Vec<(ResizeHandle, Node)>,
    drawn: Option<BarLook>,
    last_press: Option<Instant>,
    /// Where the left button went down on the bar, while it is held and the press has not become a move: in the bar's coordinates, and
    /// in the root's (where the move starts from).
    pressed_at: Option<((f64, f64), (f64, f64))>,
    /// Whether the held press on the bar has become a move of the window.
    moving: bool,
    closing: bool,
    inset: Option<f64>,
    listening: Vec<Subscription>,
}

/// Every frame of the plugin, by window.
struct Frames {
    g: Gnoblin,
    std: gnoblin::std::Objects,
    painter: Painter,
    frames: HashMap<NodeId, WindowFrame>,
}

type Shared = Rc<RefCell<Frames>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let shared: Shared = Rc::new(RefCell::new(Frames {
        g: g.clone(),
        std: g.objects()?.std()?,
        painter: Painter::new(),
        frames: HashMap::new(),
    }));
    // The compositor asks clients for server-side decorations only while a plugin says it draws them. Each generation keeps a
    // marker node in the tree while it runs: a reload starts the new generation before the old one retires, so the old one
    // takes the declaration (and the room its frames left) back only when no other generation's marker is there.
    let marker = host.create_node("node")?;
    marker.set("name", GENERATION_MARKER)?;
    marker.insert_into(&host.root()?, None)?;
    if let Some(seat) = seat(host) {
        seat.set("decorations_available", true)?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_shutdown(move |host| retire(&shared, host, &marker))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_node_created("window", move |host, node| sync(&shared, host, node.id()))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_node_destroyed("window", move |_, node| forget(&shared, node.id()))?;
    }
    for property in FOLLOWED {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("window", property, move |host, node, _| sync(&shared, host, node.id()))?;
    }
    for window in host.windows()? {
        sync(&shared, host, window.id())?;
    }
    Ok(())
}

/// The tree's seat, the first child of the root of class `seat`.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// The name of the node each running generation keeps in the tree (see `main`).
const GENERATION_MARKER: &str = "window-frames-generation";

/// This generation retires: its frames go, and unless another generation runs, the seat is told no plugin draws decorations
/// and the windows get back the room their titlebars took.
fn retire(shared: &Shared, host: &Host, marker: &Node) {
    let others = host.root().and_then(|root| root.children()).is_ok_and(|children| {
        children
            .iter()
            .any(|node| node.id() != marker.id() && node.get_text("name").is_ok_and(|name| name == GENERATION_MARKER))
    });
    let _ = marker.destroy();
    let ids: Vec<NodeId> = shared.borrow().frames.keys().copied().collect();
    for id in ids {
        forget(shared, id);
        if !others {
            // A window that went, or a model that refuses, is not an error of the retirement.
            let _ = write_inset(shared, id, 0.0);
        }
    }
    if !others && let Some(seat) = seat(host) {
        let _ = seat.set("decorations_available", false);
    }
}

/// The model's client of the window `id`: the std library's window calls take it.
fn client_of(g: &Gnoblin, id: NodeId) -> gnoblin::Result<Option<Client>> {
    let clients = g.clients()?;
    let want = id.0.to_string();
    for at in 0..clients.length()? {
        if let Some(client) = clients.at(at as i64)?
            && client.id()? == want
        {
            return Ok(Some(client));
        }
    }
    Ok(None)
}

/// Brings the frame of the window `id` up to date: makes it, places it, draws it, or takes it away.
fn sync(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    let Ok(window) = host.window(id) else {
        forget(shared, id);
        return Ok(());
    };
    if !window.is_alive() || window.decoration()? != "server" {
        if shared.borrow().frames.contains_key(&id) {
            forget(shared, id);
            write_inset(shared, id, 0.0)?;
        }
        return Ok(());
    }
    if !shared.borrow().frames.contains_key(&id) {
        let frame = build(shared, host, &window)?;
        shared.borrow_mut().frames.insert(id, frame);
    }
    place(shared, &window)
}

/// Makes the nodes of a frame and listens to their input.
fn build(shared: &Shared, host: &Host, window: &Window) -> gnoblin::Result<WindowFrame> {
    let id = window.id();
    let bar = host.create_node("buffer")?;
    bar.set("name", "titlebar")?;
    bar.set("placement", "frame")?;
    bar.insert_into(window, None)?;
    let mut listening = Vec::new();
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&bar, move |host, event| on_bar(&shared, host, id, event))?);
    }
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_property_changed(&bar, "buffer_scale", move |host, _, _| {
            let window = host.window(id)?;
            place(&shared, &window)
        })?);
    }
    let mut buttons = Vec::new();
    for button in Button::ALL {
        let node = host.create_node("buffer")?;
        node.set("name", "window-button")?;
        node.set("label", button.icon())?;
        node.insert_into(&bar, None)?;
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&node, move |host, event| on_button(&shared, host, id, button, event))?);
        buttons.push((button, node, None));
    }
    let mut handles = Vec::new();
    for handle in ResizeHandle::ALL {
        let node = host.create_node("node")?;
        node.set("name", "resize-handle")?;
        node.set("input_mode", "capture")?;
        node.insert_into(window, None)?;
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&node, move |host, event| on_handle(&shared, host, id, handle, event))?);
        handles.push((handle, node));
    }
    Ok(WindowFrame {
        bar,
        buttons,
        hovered: None,
        handles,
        drawn: None,
        last_press: None,
        pressed_at: None,
        moving: false,
        closing: false,
        inset: None,
        listening,
    })
}

/// Takes the frame of the window `id` away.
fn forget(shared: &Shared, id: NodeId) {
    let Some(frame) = shared.borrow_mut().frames.remove(&id) else {
        return;
    };
    for subscription in frame.listening {
        // A subscription of a node that went with its window is already gone.
        let _ = subscription.unsubscribe();
    }
    // The nodes go with their window when it is destroyed; a frame taken from a live window is destroyed here.
    for (_, node) in frame.handles {
        let _ = node.destroy();
    }
    for (_, node, _) in frame.buttons {
        let _ = node.destroy();
    }
    let _ = frame.bar.destroy();
}

/// Tells the window's layout how much room the frame takes above it.
fn write_inset(shared: &Shared, id: NodeId, top: f64) -> gnoblin::Result<()> {
    let (g, std) = {
        let frames = shared.borrow();
        (frames.g.clone(), frames.std.clone())
    };
    if let Some(frame) = shared.borrow_mut().frames.get_mut(&id) {
        if frame.inset == Some(top) {
            return Ok(());
        }
        frame.inset = Some(top);
    }
    let Some(client) = client_of(&g, id)? else {
        return Ok(());
    };
    ClientState::of(&std, &client)?.set_inset(&FrameInset {
        top,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })?;
    Ok(())
}

/// Places the frame's nodes from the window's size and state, and draws what changed.
fn place(shared: &Shared, window: &Window) -> gnoblin::Result<()> {
    let id = window.id();
    let (width, height) = (window.get_f64("width")?, window.get_f64("height")?);
    let fullscreen = window.is_fullscreen()?;
    let sized = !fullscreen && !window.is_maximised()? && !window.is_tiled()?;
    let look = BarLook {
        title: window.title()?,
        focused: window.is_focused()?,
        width,
        scale: 1.0,
    };
    let mut guard = shared.borrow_mut();
    let frames = &mut *guard;
    let Some(frame) = frames.frames.get_mut(&id) else {
        return Ok(());
    };
    let scale = frame.bar.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    let look = BarLook { scale, ..look };
    let bar = &frame.bar;
    bar.set("x", 0.0)?;
    bar.set("y", -BAR_HEIGHT)?;
    bar.set("width", width)?;
    bar.set("height", BAR_HEIGHT)?;
    bar.set("visible", !fullscreen)?;
    bar.set("label", look.title.as_str())?;
    let count = frame.buttons.len() as f64;
    for (at, (button, node, drawn)) in frame.buttons.iter_mut().enumerate() {
        node.set("x", width - (count - at as f64) * BAR_HEIGHT)?;
        node.set("y", 0.0)?;
        node.set("width", BAR_HEIGHT)?;
        node.set("height", BAR_HEIGHT)?;
        let want = (scale, frame.hovered == Some(*button));
        if *drawn != Some(want) {
            frames
                .painter
                .paint(node, button_view(*button, want.1), BAR_HEIGHT, BAR_HEIGHT, scale)?;
            // The hover is state a test or a screen reader can read, as the label is.
            let tags: Vec<String> = if want.1 { vec!["hover".to_owned()] } else { Vec::new() };
            node.set("tags", gnoblin::host::Value::Texts(tags))?;
            *drawn = Some(want);
        }
    }
    for (handle, node) in &frame.handles {
        let (x, y, w, h) = handle.rect(width, height, -BAR_HEIGHT);
        node.set("x", x)?;
        node.set("y", y)?;
        node.set("width", w)?;
        node.set("height", h)?;
        node.set("visible", sized)?;
    }
    if width > 0.0 && frame.drawn.as_ref() != Some(&look) {
        frames.painter.paint(bar, bar_view(&look), width, BAR_HEIGHT, scale)?;
        frame.drawn = Some(look);
    }
    drop(guard);
    write_inset(shared, id, if fullscreen { 0.0 } else { BAR_HEIGHT })
}

/// The bar: its fill, which follows focus, and the title.
fn bar_view(look: &BarLook) -> Element<'static, (), Theme, Renderer> {
    let fill = if look.focused { BAR_FOCUSED } else { BAR_UNFOCUSED };
    container(text(look.title.clone()).size(13).color(TITLE_COLOR))
        .padding([0, 8])
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            ..container::Style::default()
        })
        .into()
}

/// A window button: its glyph, centred, on a round fill while the pointer is over it.
fn button_view(button: Button, hovered: bool) -> Element<'static, (), Theme, Renderer> {
    container(text(button.glyph()).size(14).color(BUTTON_COLOR))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: hovered.then_some(Background::Color(BUTTON_HOVER)),
            border: Border {
                radius: (BAR_HEIGHT as f32 / 2.0).into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// The pointer on the bar. A press of any button takes the window as a press on it does (it gets the keyboard, and comes to the
/// top when the seat's `raise_on_click` is on); a left press held and moved `DRAG_THRESHOLD` becomes the std move drag; a double,
/// middle or right click does what the seat names.
fn on_bar(shared: &Shared, host: &Host, id: NodeId, event: &NodeEvent) -> gnoblin::Result<()> {
    match event.kind.as_str() {
        "press" => {}
        "motion" => return bar_motion(shared, id, event),
        "release" if event.button == BTN_LEFT => return bar_release(shared, id),
        _ => return Ok(()),
    }
    take_press(shared, host, id)?;
    let gesture = match event.button {
        BTN_LEFT => {
            let now = Instant::now();
            let pressed = root_point(host, id, 0.0, -BAR_HEIGHT, event)?;
            let double = {
                let mut frames = shared.borrow_mut();
                let Some(frame) = frames.frames.get_mut(&id) else {
                    return Ok(());
                };
                let double = frame.last_press.is_some_and(|at| now - at < DOUBLE_CLICK);
                frame.last_press = (!double).then_some(now);
                frame.pressed_at = (!double).then_some(((event.x, event.y), pressed));
                frame.moving = false;
                double
            };
            if !double {
                return Ok(());
            }
            ("double_click", "toggle-maximize")
        }
        BTN_MIDDLE => ("middle_click", "lower"),
        BTN_RIGHT => ("right_click", "menu"),
        _ => return Ok(()),
    };
    let (property, stock) = gesture;
    let action = seat(host)
        .and_then(|seat| seat.get_text(property).ok())
        .unwrap_or_else(|| stock.to_owned());
    run_action(shared, host, id, &action)
}

/// A press on the frame is a press on the window: the stock focus policy's answer to one (focus, and raise unless the seat's
/// `raise_on_click` is off).
fn take_press(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    let window = host.window(id)?;
    window.focus()?;
    let raise = seat(host).is_none_or(|seat| seat.get_bool("raise_on_click").unwrap_or(true));
    if raise {
        let (g, std) = handles(shared);
        if let Some(client) = client_of(&g, id)? {
            WindowState::get(&std)?.raise(&client)?;
        }
    }
    Ok(())
}

/// The pointer moved while the left button is held on the bar: once it has gone `DRAG_THRESHOLD` the press is the std move drag,
/// which carries the window from there (a maximised or snapped one floats again first, and a drop on a screen edge tiles it).
fn bar_motion(shared: &Shared, id: NodeId, event: &NodeEvent) -> gnoblin::Result<()> {
    let travelled = {
        let frames = shared.borrow();
        let Some(frame) = frames.frames.get(&id) else {
            return Ok(());
        };
        match frame.pressed_at {
            Some(((x, y), pressed)) if !frame.moving => ((event.x - x, event.y - y), pressed),
            _ => return Ok(()),
        }
    };
    let (travelled, pressed) = travelled;
    if travelled.0.hypot(travelled.1) < DRAG_THRESHOLD {
        return Ok(());
    }
    let (g, std) = handles(shared);
    let started = match client_of(&g, id)? {
        Some(client) => WindowState::get(&std)?.begin_frame_move(&client, pressed.0, pressed.1)?,
        None => false,
    };
    if let Some(frame) = shared.borrow_mut().frames.get_mut(&id) {
        if started {
            // A press that became a drag is not the first click of a double click.
            frame.moving = true;
            frame.last_press = None;
        } else {
            // A window the drag does not take (one a tiling layout places) stays put until the next press.
            frame.pressed_at = None;
        }
    }
    Ok(())
}

/// The left button came up after a press on the bar: a move it started ends, and a drop on a screen edge tiles the window.
fn bar_release(shared: &Shared, id: NodeId) -> gnoblin::Result<()> {
    let moving = match shared.borrow_mut().frames.get_mut(&id) {
        Some(frame) => {
            frame.pressed_at = None;
            std::mem::take(&mut frame.moving)
        }
        None => false,
    };
    if moving {
        let (_, std) = handles(shared);
        WindowState::get(&std)?.end_drag()?;
    }
    Ok(())
}

/// The window actions a click names.
fn run_action(shared: &Shared, host: &Host, id: NodeId, action: &str) -> gnoblin::Result<()> {
    let (g, std) = handles(shared);
    let Some(client) = client_of(&g, id)? else {
        return Ok(());
    };
    let state = WindowState::get(&std)?;
    match action {
        "toggle-maximize" => {
            if host.window(id)?.is_maximised()? {
                state.unmaximise(&client)?;
            } else {
                state.maximise(&client)?;
            }
        }
        "lower" => state.lower(&client)?,
        "minimize" => {
            state.minimise(&client)?;
        }
        "menu" => host.window(id)?.call("show_menu", &[])?,
        // Maximising along one axis has no stock behaviour: it does nothing, as `none` does.
        "toggle-maximize-horizontally" | "toggle-maximize-vertically" | "none" => {}
        other => g.log(&format!(
            "window-frames: the seat names a click action that does not exist: {other}"
        )),
    }
    Ok(())
}

/// The pointer on a window button: it shows where the pointer is, and a release over it runs its action.
fn on_button(shared: &Shared, host: &Host, id: NodeId, button: Button, event: &NodeEvent) -> gnoblin::Result<()> {
    let hover = match event.kind.as_str() {
        "enter" | "motion" => Some(Some(button)),
        "leave" => Some(None),
        _ => None,
    };
    if let Some(hover) = hover {
        let changed = match shared.borrow_mut().frames.get_mut(&id) {
            Some(frame) if frame.hovered != hover && (hover.is_some() || frame.hovered == Some(button)) => {
                frame.hovered = hover;
                true
            }
            _ => false,
        };
        return if changed {
            place(shared, &host.window(id)?)
        } else {
            Ok(())
        };
    }
    if event.kind != "release" || event.button != BTN_LEFT {
        return Ok(());
    }
    if event.x < 0.0 || event.y < 0.0 || event.x > BAR_HEIGHT || event.y > BAR_HEIGHT {
        return Ok(());
    }
    match button {
        Button::Minimise => run_action(shared, host, id, "minimize"),
        Button::Maximise => run_action(shared, host, id, "toggle-maximize"),
        Button::Close => close(shared, host, id),
    }
}

/// The pointer on a resize handle: over it the pointer shows the resize cursor of its side (off it, the client's cursor again); a
/// left press starts the std resize drag from the corner or side under the pointer, and the release ends it.
fn on_handle(shared: &Shared, host: &Host, id: NodeId, handle: ResizeHandle, event: &NodeEvent) -> gnoblin::Result<()> {
    match event.kind.as_str() {
        "enter" => show_cursor(host, handle.cursor()),
        "leave" => show_cursor(host, ""),
        "press" if event.button == BTN_LEFT => {
            let (width, height) = {
                let window = host.window(id)?;
                (window.get_f64("width")?, window.get_f64("height")?)
            };
            let (x, y, _, _) = handle.rect(width, height, -BAR_HEIGHT);
            let pressed = root_point(host, id, x, y, event)?;
            let (g, std) = handles(shared);
            if let Some(client) = client_of(&g, id)? {
                WindowState::get(&std)?.begin_frame_resize(&client, pressed.0, pressed.1)?;
            }
            Ok(())
        }
        "release" if event.button == BTN_LEFT => {
            let (_, std) = handles(shared);
            WindowState::get(&std)?.end_drag()
        }
        _ => Ok(()),
    }
}

/// Shows the theme cursor `name` over the desktop, or, when it is empty, the one the client under the pointer asked for.
fn show_cursor(host: &Host, name: &str) -> gnoblin::Result<()> {
    match seat(host) {
        Some(seat) => Ok(seat.set("cursor_shape", name)?),
        None => Ok(()),
    }
}

/// Where a pointer event on a frame node at `left`, `top` in the window's coordinates is, in the root's: where a drag starts from.
fn root_point(host: &Host, id: NodeId, left: f64, top: f64, event: &NodeEvent) -> gnoblin::Result<(f64, f64)> {
    let window = host.window(id)?;
    Ok((
        window.get_f64("x")? + left + event.x,
        window.get_f64("y")? + top + event.y,
    ))
}

/// Fades the window out and asks it to close after the fade; a window still there later fades back in. A second close while it
/// fades does nothing.
fn close(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    {
        let mut frames = shared.borrow_mut();
        let Some(frame) = frames.frames.get_mut(&id) else {
            return Ok(());
        };
        if frame.closing {
            return Ok(());
        }
        frame.closing = true;
    }
    let window = host.window(id)?;
    let seconds = f64::from(CLOSE_FADE_MS) / 1000.0;
    window.set_animated("opacity", 0.0, seconds)?;
    window.set_animated("scale", vec![0.92, 0.92, 1.0], seconds)?;
    let g = shared.borrow().g.clone();
    let shared = Rc::clone(shared);
    g.host().after(CLOSE_FADE_MS, move |host| -> gnoblin::Result<()> {
        let Ok(window) = host.window(id) else {
            return Ok(());
        };
        window.close()?;
        let shared = Rc::clone(&shared);
        host.after(CLOSE_RESTORE_MS, move |host| -> gnoblin::Result<()> {
            if let Some(frame) = shared.borrow_mut().frames.get_mut(&id) {
                frame.closing = false;
            }
            let Ok(window) = host.window(id) else {
                return Ok(());
            };
            if !window.is_alive() {
                return Ok(());
            }
            window.set_animated("opacity", 1.0, RESTORE_SECONDS)?;
            window.set_animated("scale", vec![1.0, 1.0, 1.0], RESTORE_SECONDS)?;
            Ok(())
        })?;
        Ok(())
    })?;
    host.log(&format!("window-frames: closing window {}", id.0));
    Ok(())
}

/// The root of the model and the std library's classes.
fn handles(shared: &Shared) -> (Gnoblin, gnoblin::std::Objects) {
    let frames = shared.borrow();
    (frames.g.clone(), frames.std.clone())
}
