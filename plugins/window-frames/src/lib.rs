//! Bundled plugin `window-frames`: a titlebar and edge and corner resize handles on every window whose frame the compositor
//! leaves to the plugin (`decoration` `server`), except a window whose node carries the tag `frameless` (the bundled
//! `window-rules` sets it for a rule's `decoration "none"`): that one stays bare.
//!
//! Gnoblin draws no UI: this plugin renders its titlebar with iced (the tiny-skia renderer, on the CPU) and hands the pictures
//! to the compositor as `buffer` nodes under the window. The bar is one buffer (its `label` is the window's title) whose
//! picture is its fill, one pixel wide, which the compositor stretches over the bar; the title is a buffer of its own, as wide
//! as the title, and each window button is a buffer of its own (its `label` is the button's icon name), so a screen reader
//! or a test finds them. A resize only moves them: no picture is painted again while the window's size changes (see `look`).
//!
//! - A press on the bar moves the window (std `WindowState.begin_move`); a double, middle or right click does what std's
//!   `WindowState.titlebar_double_click`, `titlebar_middle_click` and `titlebar_right_click` say (maximise, lower, minimise or the
//!   window menu; the bundled `window-state` plugin sets them from its block of `config.kdl`).
//! - The buttons minimise, maximise (on a maximised window, restore: its `label` is then `window-restore-symbolic`) and close; close fades the window out over 180 ms, then asks it to close, and fades it
//!   back in when it is still there 1.5 s later (a client that asks "save changes?").
//! - The eight handles round the window start a resize (std `WindowState.begin_resize`). They reach outside the window and
//!   give way to windows (`yield_to_windows`): over another window's content or frame a press is that window's, and only
//!   over the desktop, a wallpaper or a panel does it start a resize.
//! - The bar's height is the room the window's layout leaves above it (std `ClientState.inset`).
//!
//! To learn from: `buffer` nodes under a window, the room a frame takes (`ClientState.inset`) and moves and resizes started from a
//! press. [Draw your own window frames](https://gnoblin.org/docs/recipes/window-frame) explains what a frame plugin does.
//!
//! Its block of `config.kdl` sets how far the handles reach outside the window's edges (`resize-reach`, 20 logical pixels by
//! default); a saved change moves the handles of every frame (`g.on_config`).
//!
//! Turn it off with `window-frames false` in `config.kdl`.

mod config;
mod look;
mod picture;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientState, FocusPolicy, FrameInset, TitlebarAction, WindowState};
use gnoblin::tree::{Node, NodeEvent, NodeId, Value, Window};
use gnoblin::{Gnoblin, Host, Subscription};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::text::{Shaping, Wrapping};
use iced_core::{Background, Border, Color, Element, Length, Padding, Theme};
use iced_renderer::Renderer;
use iced_widget::{Space, Stack, container, text};

use look::{BAR_HEIGHT, BUTTONS, ButtonLook, FILL_WIDTH, Painted, TITLE_LEFT, TitleLook, title_width};
use picture::Painter;

/// The title's text size, in logical pixels, and how its glyphs are shaped: the picture and the measure of its width agree.
const TITLE_SIZE: f32 = 13.0;
const TITLE_SHAPING: Shaping = Shaping::Auto;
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
/// A button's fill under the pointer while `appearance.accent` sets none.
const BUTTON_HOVER: Color = Color::from_rgba8(0xcd, 0xd6, 0xf4, 0.18);

/// How a button under the pointer looks: the `appearance` object's accent behind the glyph, and its corner radius (never rounder
/// than the round button); else a faint fill and a round button.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    hover: Color,
    hover_glyph: Color,
    radius: f32,
}

impl Look {
    fn of(g: &Gnoblin) -> Look {
        let appearance = g.appearance().ok();
        let accent = appearance
            .as_ref()
            .and_then(|appearance| appearance.accent_colour().ok())
            .and_then(|colour| hex(&colour));
        let round = (BAR_HEIGHT / 2.0) as f32;
        let radius = appearance
            .and_then(|appearance| appearance.corner_radius().ok())
            .filter(|radius| *radius >= 0.0)
            .map_or(round, |radius| (radius as f32).min(round));
        let (hover, hover_glyph) = accent.map_or((BUTTON_HOVER, BUTTON_COLOR), |accent| (accent, on(accent)));
        Look {
            hover,
            hover_glyph,
            radius,
        }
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

/// The window properties a frame follows.
const FOLLOWED: [&str; 10] = [
    "title",
    "focused",
    "fullscreen",
    "maximised",
    "tiled",
    "width",
    "height",
    "decoration",
    "minimised",
    "tags",
];

/// The tag that asks for a window to have no frame.
const FRAMELESS_TAG: &str = "frameless";

/// Whether the window's node carries [`FRAMELESS_TAG`].
fn frameless(window: &Window) -> bool {
    matches!(window.get("tags"), Ok(gnoblin::tree::Value::Texts(tags)) if tags.iter().any(|tag| tag == FRAMELESS_TAG))
}

/// The window buttons, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Minimise,
    Maximise,
    Close,
}

impl Button {
    const ALL: [Button; 3] = [Button::Minimise, Button::Maximise, Button::Close];

    /// The icon theme's name for the button's icon: its `label`. The maximise button of a maximised window (`restores`) is the
    /// restore button.
    fn icon(self, restores: bool) -> &'static str {
        match self {
            Button::Minimise => "window-minimize-symbolic",
            Button::Maximise if restores => "window-restore-symbolic",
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

/// What keeps a handle on the window's edges: the compositor works the handle's rectangle out from the window's size
/// (`pin`, `pin_offset`), in the frame that shows the size.
struct HandlePins {
    /// The window's edges the handle keeps to.
    edges: Vec<&'static str>,
    /// How far each lies from the window's, `[left, top, right, bottom]`.
    offset: [f64; 4],
    /// The handle's place and size along what no edge fixes, `[x, y, width, height]`.
    own: [f64; 4],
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

    /// The handle's rectangle in the window's coordinates, `[x, y, width, height]`: `top` is where the frame starts above the
    /// content, and the handle reaches `reach` logical pixels outside the window.
    fn rect(self, width: f64, height: f64, top: f64, reach: f64) -> [f64; 4] {
        let tall = height - top;
        match self {
            ResizeHandle::Top => [0.0, top - reach, width, reach],
            ResizeHandle::Bottom => [0.0, height, width, reach],
            ResizeHandle::Left => [-reach, top, reach, tall],
            ResizeHandle::Right => [width, top, reach, tall],
            ResizeHandle::TopLeft => [-reach, top - reach, reach, reach],
            ResizeHandle::TopRight => [width, top - reach, reach, reach],
            ResizeHandle::BottomLeft => [-reach, height, reach, reach],
            ResizeHandle::BottomRight => [width, height, reach, reach],
        }
    }

    /// The edges the handle keeps to, their distances and the handle's own place and size, for a frame that starts `top` above
    /// the content and a handle that reaches `reach` logical pixels outside the window. It gives [`Self::rect`] at every size of
    /// the window.
    fn pins(self, top: f64, reach: f64) -> HandlePins {
        let (edges, offset, own) = match self {
            ResizeHandle::Top => (vec!["left", "right"], [0.0; 4], [0.0, top - reach, 0.0, reach]),
            ResizeHandle::Bottom => (
                vec!["left", "right", "bottom"],
                [0.0, 0.0, 0.0, -reach],
                [0.0, 0.0, 0.0, reach],
            ),
            ResizeHandle::Left => (
                vec!["left", "top", "bottom"],
                [-reach, top, 0.0, 0.0],
                [0.0, 0.0, reach, 0.0],
            ),
            ResizeHandle::Right => (
                vec!["right", "top", "bottom"],
                [0.0, top, -reach, 0.0],
                [0.0, 0.0, reach, 0.0],
            ),
            ResizeHandle::TopLeft => (
                vec!["left", "top"],
                [-reach, top - reach, 0.0, 0.0],
                [0.0, 0.0, reach, reach],
            ),
            ResizeHandle::TopRight => (
                vec!["right", "top"],
                [0.0, top - reach, -reach, 0.0],
                [0.0, 0.0, reach, reach],
            ),
            ResizeHandle::BottomLeft => (
                vec!["left", "bottom"],
                [-reach, 0.0, 0.0, -reach],
                [0.0, 0.0, reach, reach],
            ),
            ResizeHandle::BottomRight => (
                vec!["right", "bottom"],
                [0.0, 0.0, -reach, -reach],
                [0.0, 0.0, reach, reach],
            ),
        };
        HandlePins { edges, offset, own }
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

/// The window's size and state, as a frame's places are written for them: a place writes the frame's nodes again only when
/// this changed, and then only the properties that did.
#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    width: f64,
    height: f64,
    fullscreen: bool,
    /// Neither fullscreen, maximised nor tiled: the handles resize it.
    sized: bool,
    /// How far the handles reach outside the window (`resize-reach`).
    reach: f64,
}

/// One window's frame.
struct WindowFrame {
    /// The bar: its picture is its fill, stretched over it.
    bar: Node,
    /// The title, on the bar, as wide as it shows.
    title: Node,
    /// Each button and its node.
    buttons: Vec<(Button, Node)>,
    /// The button the pointer is over.
    hovered: Option<Button>,
    handles: Vec<(ResizeHandle, Node)>,
    /// What the nodes' places were last written for.
    placed: Option<Geometry>,
    /// The bar's `label`, as last written.
    label: Option<String>,
    /// The title the width was measured for, and how wide all of it is.
    title_natural: Option<(String, f64)>,
    /// How wide the title node was last written: 0 is hidden.
    title_shown: Option<f64>,
    /// What the pictures were last painted with.
    painted: Painted,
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

const _: () = assert!(Button::ALL.len() == BUTTONS, "look::BUTTONS counts the window buttons");

/// Every frame of the plugin, by window.
struct Frames {
    g: Gnoblin,
    std: gnoblin::stdlib::Objects,
    painter: Painter,
    frames: HashMap<NodeId, WindowFrame>,
    /// What the `appearance` object said when it last changed.
    look: Look,
    /// How far the handles reach outside a window, from the block of `config.kdl`.
    reach: f64,
}

type Shared = Rc<RefCell<Frames>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let (settings, problems) = config::read(&g.config()?);
    for problem in &problems {
        g.report_config(problem);
    }
    let shared: Shared = Rc::new(RefCell::new(Frames {
        g: g.clone(),
        std: g.objects()?.std()?,
        painter: Painter::new(),
        frames: HashMap::new(),
        look: Look::of(g),
        reach: settings.resize_reach,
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
    {
        let appearance = g.appearance()?;
        let shared = Rc::clone(&shared);
        appearance
            .on_accent_colour_changed(move |g, _| restyle(&shared, g))?
            .keep();
    }
    {
        let appearance = g.appearance()?;
        let shared = Rc::clone(&shared);
        appearance
            .on_corner_radius_changed(move |g, _| restyle(&shared, g))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| reconfigure(&shared, g, block))?;
    }
    for window in host.windows()? {
        sync(&shared, host, window.id())?;
    }
    Ok(())
}

/// A saved block of `config.kdl`: its mistakes are reported, and a new reach moves every frame's handles.
fn reconfigure(shared: &Shared, g: &Gnoblin, block: &gnoblin::config::Block) {
    let (settings, problems) = config::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    let ids: Vec<NodeId> = {
        let mut frames = shared.borrow_mut();
        if frames.reach == settings.resize_reach {
            return;
        }
        frames.reach = settings.resize_reach;
        frames.frames.keys().copied().collect()
    };
    for id in ids {
        if let Err(error) = sync(shared, g.host(), id) {
            g.log(&format!("window-frames: a frame's handles were not moved: {error}"));
        }
    }
}

/// The `appearance` object changed: every frame's buttons are painted again with what it says now.
fn restyle(shared: &Shared, g: &Gnoblin) {
    let look = Look::of(g);
    let ids: Vec<NodeId> = {
        let mut frames = shared.borrow_mut();
        if frames.look == look {
            return;
        }
        frames.look = look;
        for frame in frames.frames.values_mut() {
            frame.painted = Painted::default();
        }
        frames.frames.keys().copied().collect()
    };
    for id in ids {
        if let Err(error) = sync(shared, g.host(), id) {
            g.log(&format!("window-frames: a frame was not drawn again: {error}"));
        }
    }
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
    if !window.is_alive() || window.decoration()? != "server" || frameless(&window) {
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

/// Makes the nodes of a frame and listens to their input. What never changes with the window's size is written here once.
fn build(shared: &Shared, host: &Host, window: &Window) -> gnoblin::Result<WindowFrame> {
    let id = window.id();
    let bar = host.create_node("buffer")?;
    bar.set("name", "titlebar")?;
    bar.set("placement", "frame")?;
    bar.set("y", -BAR_HEIGHT)?;
    bar.set("height", BAR_HEIGHT)?;
    // The bar is as wide as the window in every frame that shows the window: the compositor works its width out.
    bar.set("pin", Value::Texts(vec!["left".to_owned(), "right".to_owned()]))?;
    bar.set("pin_offset", vec![0.0; 4])?;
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
    // The title shows the bar's `label`; it takes no input, so a press on it is a press on the bar.
    let title = host.create_node("buffer")?;
    title.set("name", "title")?;
    title.set("input", false)?;
    title.set("x", TITLE_LEFT)?;
    title.set("y", 0.0)?;
    title.set("height", BAR_HEIGHT)?;
    title.insert_into(&bar, None)?;
    let mut buttons = Vec::new();
    for (at, button) in Button::ALL.into_iter().enumerate() {
        let node = host.create_node("buffer")?;
        node.set("name", "window-button")?;
        node.set("label", button.icon(window.is_maximised()?))?;
        node.set("y", 0.0)?;
        node.set("width", BAR_HEIGHT)?;
        node.set("height", BAR_HEIGHT)?;
        // The buttons sit at the bar's right edge, the same distance from it however wide the window is.
        node.set("pin", Value::Texts(vec!["right".to_owned()]))?;
        node.set(
            "pin_offset",
            vec![0.0, 0.0, (BUTTONS - 1 - at) as f64 * BAR_HEIGHT, 0.0],
        )?;
        node.insert_into(&bar, None)?;
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&node, move |host, event| on_button(&shared, host, id, button, event))?);
        buttons.push((button, node));
    }
    let mut handles = Vec::new();
    for handle in ResizeHandle::ALL {
        let node = host.create_node("node")?;
        node.set("name", "resize-handle")?;
        node.set("input_mode", "capture")?;
        // The handle lies outside the window, over whatever is beside it: it gives way to any window there.
        node.set("yield_to_windows", true)?;
        node.insert_into(window, None)?;
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&node, move |host, event| on_handle(&shared, host, id, handle, event))?);
        handles.push((handle, node));
    }
    Ok(WindowFrame {
        bar,
        title,
        buttons,
        hovered: None,
        handles,
        placed: None,
        label: None,
        title_natural: None,
        title_shown: None,
        painted: Painted::default(),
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
    for (_, node) in frame.buttons {
        let _ = node.destroy();
    }
    let _ = frame.title.destroy();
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

/// Places the frame's nodes from the window's size and state, and paints the pictures whose look changed (see `look`: a resize
/// paints none). Only what changed is written: a drag writes the bar's width, the buttons' and the handles' places.
fn place(shared: &Shared, window: &Window) -> gnoblin::Result<()> {
    let id = window.id();
    let fullscreen = window.is_fullscreen()?;
    let maximised = window.is_maximised()?;
    let geometry = Geometry {
        width: window.get_f64("width")?,
        height: window.get_f64("height")?,
        fullscreen,
        sized: !fullscreen && !maximised && !window.is_tiled()?,
        reach: shared.borrow().reach,
    };
    let title = window.title()?;
    let focused = window.is_focused()?;
    let mut guard = shared.borrow_mut();
    let frames = &mut *guard;
    let Some(frame) = frames.frames.get_mut(&id) else {
        return Ok(());
    };
    let painter = &mut frames.painter;
    let look = frames.look;
    let scale = frame.bar.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    if frame.placed != Some(geometry) {
        write_places(frame, geometry)?;
        frame.placed = Some(geometry);
    }
    if frame.label.as_deref() != Some(title.as_str()) {
        frame.bar.set("label", title.as_str())?;
        frame.label = Some(title.clone());
    }
    if frame.painted.wants_fill(focused, scale) {
        painter.paint(&frame.bar, fill_view(focused), FILL_WIDTH, BAR_HEIGHT, scale)?;
        frame.painted.painted_fill(focused, scale);
    }
    let natural = match &frame.title_natural {
        Some((measured, width)) if *measured == title => *width,
        _ => {
            let width = painter.text_width(&title, TITLE_SIZE, TITLE_SHAPING);
            frame.title_natural = Some((title.clone(), width));
            width
        }
    };
    let shown = title_width(geometry.width, natural);
    if frame.title_shown != Some(shown) {
        frame.title.set("width", shown)?;
        frame.title.set("visible", shown > 0.0)?;
        frame.title_shown = Some(shown);
    }
    if shown > 0.0 {
        let look = TitleLook {
            text: title,
            width: shown,
            scale,
        };
        if frame.painted.wants_title(&look) {
            painter.paint(&frame.title, title_view(&look.text), look.width, BAR_HEIGHT, scale)?;
            frame.painted.painted_title(look);
        }
    }
    for (at, (button, node)) in frame.buttons.iter().enumerate() {
        let painted = ButtonLook {
            scale,
            hovered: frame.hovered == Some(*button),
            restores: *button == Button::Maximise && maximised,
        };
        if frame.painted.wants_button(at, painted) {
            painter.paint(node, button_view(*button, painted, look), BAR_HEIGHT, BAR_HEIGHT, scale)?;
            // The hover and the icon are state a test or a screen reader can read.
            let tags: Vec<String> = if painted.hovered {
                vec!["hover".to_owned()]
            } else {
                Vec::new()
            };
            node.set("tags", gnoblin::tree::Value::Texts(tags))?;
            node.set("label", button.icon(painted.restores))?;
            frame.painted.painted_button(at, painted);
        }
    }
    drop(guard);
    write_inset(shared, id, if fullscreen { 0.0 } else { BAR_HEIGHT })
}

/// Writes the places of a frame's nodes that differ between what they were last written for and `now`. The bar, the buttons and
/// the handles keep to the window's edges (`pin`), so the window's size writes none of them.
fn write_places(frame: &WindowFrame, now: Geometry) -> gnoblin::Result<()> {
    let before = frame.placed;
    if before.is_none_or(|before| before.fullscreen != now.fullscreen) {
        frame.bar.set("visible", !now.fullscreen)?;
    }
    for (handle, node) in &frame.handles {
        if before.is_none_or(|before| before.reach != now.reach) {
            let pins = handle.pins(-BAR_HEIGHT, now.reach);
            let [x, y, width, height] = pins.own;
            node.set("x", x)?;
            node.set("y", y)?;
            node.set("width", width)?;
            node.set("height", height)?;
            node.set(
                "pin",
                Value::Texts(pins.edges.iter().map(|edge| (*edge).to_owned()).collect()),
            )?;
            node.set("pin_offset", pins.offset.to_vec())?;
        }
        if before.is_none_or(|before| before.sized != now.sized) {
            node.set("visible", now.sized)?;
        }
    }
    Ok(())
}

/// The bar's fill, which follows focus: one pixel wide, stretched over the bar.
fn fill_view(focused: bool) -> Element<'static, (), Theme, Renderer> {
    let fill = if focused { BAR_FOCUSED } else { BAR_UNFOCUSED };
    container(Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            ..container::Style::default()
        })
        .into()
}

/// The title, on one line, centred in the bar's height over a clear background: the bar's fill shows round it.
fn title_view(title: &str) -> Element<'static, (), Theme, Renderer> {
    container(
        text(title.to_owned())
            .size(TITLE_SIZE)
            .color(TITLE_COLOR)
            .shaping(TITLE_SHAPING)
            .wrapping(Wrapping::None),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Vertical::Center)
    .into()
}

/// A window button: its glyph, centred, on a fill while the pointer is over it. The restore button's glyph is two squares, one
/// behind the other, drawn as outlines.
fn button_view(button: Button, painted: ButtonLook, look: Look) -> Element<'static, (), Theme, Renderer> {
    let hovered = painted.hovered;
    let glyph = if hovered { look.hover_glyph } else { BUTTON_COLOR };
    let shown: Element<'static, (), Theme, Renderer> = if painted.restores {
        restore_glyph(glyph)
    } else {
        text(button.glyph()).size(14).color(glyph).into()
    };
    container(shown)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: hovered.then_some(Background::Color(look.hover)),
            border: Border {
                radius: look.radius.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// The restore glyph in `colour`: two square outlines, the front one down and left of the one behind.
fn restore_glyph(colour: Color) -> Element<'static, (), Theme, Renderer> {
    let square = |left: f32, top: f32| {
        container(
            container(Space::new())
                .width(Length::Fixed(RESTORE_SQUARE))
                .height(Length::Fixed(RESTORE_SQUARE))
                .style(move |_| container::Style {
                    border: Border {
                        color: colour,
                        width: 1.0,
                        radius: 1.0.into(),
                    },
                    ..container::Style::default()
                }),
        )
        .padding(Padding {
            top,
            left,
            right: 0.0,
            bottom: 0.0,
        })
    };
    Stack::with_children([square(RESTORE_OFFSET, 0.0).into(), square(0.0, RESTORE_OFFSET).into()])
        .width(Length::Fixed(RESTORE_SQUARE + RESTORE_OFFSET))
        .height(Length::Fixed(RESTORE_SQUARE + RESTORE_OFFSET))
        .into()
}

/// The side of each square of the restore glyph, and how far apart the two are, in logical pixels.
const RESTORE_SQUARE: f32 = 8.0;
const RESTORE_OFFSET: f32 = 3.0;

/// The pointer on the bar. A press of any button takes the window as a press on it does (it gets the keyboard, and comes to the
/// top when std's focus settings say `raise_on_click`); a left press held and moved `DRAG_THRESHOLD` becomes the std move drag; a
/// double, middle or right click does what std's `WindowState.titlebar_*` names.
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
            Gesture::Double
        }
        BTN_MIDDLE => Gesture::Middle,
        BTN_RIGHT => Gesture::Right,
        _ => return Ok(()),
    };
    let state = WindowState::get(&handles(shared).1)?;
    let action = match gesture {
        Gesture::Double => state.titlebar_double_click()?,
        Gesture::Middle => state.titlebar_middle_click()?,
        Gesture::Right => state.titlebar_right_click()?,
    };
    run_action(shared, host, id, action)
}

/// A click on the bar that runs a titlebar action.
enum Gesture {
    Double,
    Middle,
    Right,
}

/// A press on the frame is a press on the window: the stock focus policy's answer to one (focus, and raise unless std's focus
/// settings turn `raise_on_click` off).
fn take_press(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    let window = host.window(id)?;
    window.focus()?;
    let (g, std) = handles(shared);
    let raise = FocusPolicy::get(&std)?
        .settings()?
        .is_none_or(|settings| settings.raise_on_click);
    if raise && let Some(client) = client_of(&g, id)? {
        WindowState::get(&std)?.raise(&client)?;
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

/// The window action a click names.
fn run_action(shared: &Shared, host: &Host, id: NodeId, action: TitlebarAction) -> gnoblin::Result<()> {
    let (g, std) = handles(shared);
    let Some(client) = client_of(&g, id)? else {
        return Ok(());
    };
    let state = WindowState::get(&std)?;
    match action {
        TitlebarAction::ToggleMaximize => {
            if host.window(id)?.is_maximised()? {
                state.unmaximise(&client)?;
            } else {
                state.maximise(&client)?;
            }
        }
        TitlebarAction::Lower => state.lower(&client)?,
        TitlebarAction::Minimize => {
            state.minimise(&client)?;
        }
        TitlebarAction::Menu => host.window(id)?.call("show_menu", &[])?,
        // Maximising along one axis has no stock behaviour: it does nothing, as `none` does.
        TitlebarAction::ToggleMaximizeHorizontally
        | TitlebarAction::ToggleMaximizeVertically
        | TitlebarAction::None => {}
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
        Button::Minimise => run_action(shared, host, id, TitlebarAction::Minimize),
        Button::Maximise => run_action(shared, host, id, TitlebarAction::ToggleMaximize),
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
            let reach = shared.borrow().reach;
            let [x, y, ..] = handle.rect(width, height, -BAR_HEIGHT, reach);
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
fn handles(shared: &Shared) -> (Gnoblin, gnoblin::stdlib::Objects) {
    let frames = shared.borrow();
    (frames.g.clone(), frames.std.clone())
}
