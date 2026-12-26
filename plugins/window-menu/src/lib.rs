//! Bundled plugin `window-menu`: the window menu, with Always on top, and moving and resizing a window with the arrow keys
//! (`Repositioning`).
//!
//! - The menu opens where a window asks for it: a client's `show_window_menu`, or a titlebar's right click or menu (the
//!   frame calls the window's `show_menu`), and Alt+space opens the focused window's with its first item chosen, so Return
//!   runs it. A menu the pointer or a client opened has no item chosen until the pointer or a key chooses one.
//! - Its Move and Resize items, Alt+F7 (move) and Alt+F8 (resize) put the window in the keyboard mode: the arrow keys move
//!   or resize it, Return keeps it, Escape puts it back. A window the mode does not take (maximised, fullscreen, tiled) is
//!   left alone, and its Move and Resize items are disabled. While the mode runs a hint says which it is and which keys end
//!   it.
//! - Up and Down choose an item, Return runs it, Escape or a press outside the menu closes it.
//! - "Move to workspace" opens the list of workspaces beside it when the pointer comes onto its row, or with Right or Return.
//!   Left or Escape closes the list; a list the keyboard closed stays closed until the pointer comes onto another row.
//!
//! Gnoblin draws no UI: the plugin renders the menu with iced (the tiny-skia renderer, on the CPU) into `buffer` nodes, one
//! for each card and one per item, whose `label` is the item's text.
//!
//! To learn from: a menu and a submenu drawn into `buffer` nodes, keyboard navigation, and moving a window with the keys.
//!
//! Turn it off with `window-menu false` in `config.kdl`: the menu, its keys and the keyboard mode go with it.

mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientState, Repositioning, WindowState};
use gnoblin::tree::{Node, NodeEvent, NodeId, Window, WindowRequest};
use gnoblin::{Gnoblin, Host, Subscription};
use iced_core::alignment::Vertical;
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{container, row, text};

use picture::Painter;

/// The keys that move and resize the focused window with the arrow keys.
const MOVE_KEY: &str = "Alt+F7";
const RESIZE_KEY: &str = "Alt+F8";
/// The key that opens the focused window's menu at its top-left corner.
const MENU_KEY: &str = "Alt+space";

const ITEM_HEIGHT: f64 = 28.0;
const SEPARATOR_HEIGHT: f64 = 9.0;
const PAD: f64 = 4.0;
const WIDTH: f64 = 220.0;
/// How far a list overlaps the card it opens from.
const SUB_OVERLAP: f64 = 4.0;

/// Where the keyboard mode's hint sits, from the top left corner of the window's output, and its size.
const HINT_AT: f64 = 20.0;
const HINT_WIDTH: f64 = 520.0;
const HINT_HEIGHT: f64 = 36.0;

const CARD: Color = Color::from_rgb8(0x1e, 0x1e, 0x2e);
/// The highlighted row while `appearance.accent` sets none, and its text.
const HOT: Color = Color::from_rgb8(0x89, 0xb4, 0xfa);
const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const HOT_TEXT: Color = Color::from_rgb8(0x11, 0x11, 0x1b);
const OFF: Color = Color::from_rgb8(0x6c, 0x70, 0x86);
const LINE: Color = Color::from_rgb8(0x45, 0x47, 0x5a);
/// The card's corner radius while `appearance.radius` sets none; a row's is half the card's.
const RADIUS: f64 = 8.0;

/// The highlighted row's fill and text and the card's corner radius: the `appearance` object's, else the menu's own.
#[derive(Clone, Copy)]
struct Look {
    hot: Color,
    hot_text: Color,
    radius: f32,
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
        let (hot, hot_text) = accent.map_or((HOT, HOT_TEXT), |accent| (accent, on(accent)));
        Look {
            hot,
            hot_text,
            radius: radius as f32,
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

/// The evdev code of the left button.
const BTN_LEFT: u64 = 0x110;

/// What an item does.
#[derive(Clone, Debug, PartialEq)]
enum MenuAction {
    Maximise,
    Restore,
    Minimise,
    MoveWithKeys,
    ResizeWithKeys,
    ToggleAbove,
    /// Opens the list of workspaces.
    Workspaces,
    MoveToWorkspace(String),
    Close,
}

/// One row of a menu: an item, or a separator when `action` is none.
#[derive(Clone, Debug)]
struct MenuItem {
    label: String,
    hint: &'static str,
    action: Option<MenuAction>,
    enabled: bool,
    checked: bool,
}

impl MenuItem {
    fn of(label: impl Into<String>, action: MenuAction) -> MenuItem {
        MenuItem {
            label: label.into(),
            hint: "",
            action: Some(action),
            enabled: true,
            checked: false,
        }
    }

    fn gap() -> MenuItem {
        MenuItem {
            label: String::new(),
            hint: "",
            action: None,
            enabled: false,
            checked: false,
        }
    }

    fn height(&self) -> f64 {
        if self.action.is_some() {
            ITEM_HEIGHT
        } else {
            SEPARATOR_HEIGHT
        }
    }

    fn opens_list(&self) -> bool {
        self.action == Some(MenuAction::Workspaces)
    }
}

/// A card of rows: the menu, or the list of workspaces beside it.
struct MenuCard {
    card: Node,
    rows: Vec<(MenuItem, Node)>,
    selected: Option<usize>,
}

impl MenuCard {
    /// The rows the keys can choose.
    fn choosable(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, (item, _))| item.action.is_some() && item.enabled)
            .map(|(index, _)| index)
            .collect()
    }
}

/// Which card an event or a key is for.
#[derive(Clone, Copy, PartialEq)]
enum Which {
    Menu,
    List,
}

/// The open menu.
struct OpenMenu {
    window: NodeId,
    layer: Node,
    /// The output the menu is on: x, y, width, height.
    screen: (f64, f64, f64, f64),
    menu: MenuCard,
    list: Option<MenuCard>,
    /// The menu row the pointer is on. Only coming onto another row opens that row's list, so a list the keyboard closed
    /// stays closed while the pointer moves on its row.
    hovered: Option<usize>,
    before: Option<Node>,
    listening: Vec<Subscription>,
    list_listening: Vec<Subscription>,
}

/// The plugin's state.
struct Menu {
    g: Gnoblin,
    std: gnoblin::stdlib::Objects,
    painter: Painter,
    open: Option<OpenMenu>,
    /// The hint of the running keyboard mode.
    hint: Option<Node>,
}

type Shared = Rc<RefCell<Menu>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    // The menu's Move and Resize and the two keys below need the keyboard mode in the same plugin.
    let repositioning = Repositioning::get(&objects)?;
    repositioning.start()?;
    let shared: Shared = Rc::new(RefCell::new(Menu {
        g: g.clone(),
        std: objects,
        painter: Painter::new(),
        open: None,
        hint: None,
    }));
    let host = g.host();
    {
        let shared = Rc::clone(&shared);
        // The listener lives as long as the generation: it is kept by the closure the shutdown hook holds.
        // The signal comes on the library's turn, which may be after a new mode began: the hint goes only when none runs.
        let ended = repositioning.on_ended(move |_, _, _| {
            let std = shared.borrow().std.clone();
            let running = Repositioning::get(&std)
                .and_then(|repositioning| repositioning.current())
                .is_ok_and(|current| current.is_some());
            if !running {
                hide_hint(&shared);
            }
        })?;
        host.on_shutdown(move |_| drop(ended))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_window_request(move |host, window, request: &WindowRequest| {
            if request.name == "menu" {
                show(&shared, host, window, request.x, request.y, false)
            } else {
                Ok(())
            }
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_node_destroyed("window", move |_, node| {
            let id = node.id();
            let closing = shared.borrow().open.as_ref().is_some_and(|open| open.window == id);
            if closing {
                close(&shared);
            }
        })?;
    }

    let seat = g.input()?.primary()?;
    {
        let shared = Rc::clone(&shared);
        seat.bind_with(
            MENU_KEY,
            Some(move |g: &Gnoblin, _event| {
                let host = g.host();
                let focused = crate::seat(host).and_then(|seat| seat.get_node("focus").ok().flatten());
                if let Some(window) = focused.and_then(|node| host.window(node.id()).ok()) {
                    let (x, y) = (window.get_f64("x")?, window.get_f64("y")?);
                    show(&shared, host, &window, x, y, true)?;
                }
                Ok(true)
            }),
            None,
        )?;
    }
    for (key, resize) in [(MOVE_KEY, false), (RESIZE_KEY, true)] {
        let shared = Rc::clone(&shared);
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                if let Some(client) = g.clients()?.focused()? {
                    reposition(&shared, g.host(), &client, resize)?;
                }
                Ok(true)
            }),
            None,
        )?;
    }
    Ok(())
}

/// The model's client of the window `id`.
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

/// The tree's seat.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// The output that holds (`x`, `y`): x, y, width, height.
fn output_at(host: &Host, x: f64, y: f64) -> Option<(f64, f64, f64, f64)> {
    host.outputs().ok()?.into_iter().find_map(|output| {
        let (ox, oy) = (output.get_f64("x").ok()?, output.get_f64("y").ok()?);
        let (ow, oh) = (output.get_f64("width").ok()?, output.get_f64("height").ok()?);
        (x >= ox && y >= oy && x < ox + ow && y < oy + oh).then_some((ox, oy, ow, oh))
    })
}

/// Whether the std library holds `window` as snapped to an edge.
fn snapped(shared: &Shared, window: NodeId) -> gnoblin::Result<bool> {
    let (g, std) = {
        let menu = shared.borrow();
        (menu.g.clone(), menu.std.clone())
    };
    Ok(match client_of(&g, window)? {
        Some(client) => ClientState::of(&std, &client)?.snap()?.is_some(),
        None => false,
    })
}

/// The items of `window`'s menu.
fn items(shared: &Shared, window: &Window) -> gnoblin::Result<Vec<MenuItem>> {
    let maximised = window.is_maximised()?;
    let fullscreen = window.is_fullscreen()?;
    let floating = !(maximised || fullscreen || window.is_tiled()?);
    let restores = maximised || fullscreen || snapped(shared, window.id())?;
    let mut items = vec![
        if restores {
            MenuItem::of("Restore", MenuAction::Restore)
        } else {
            MenuItem::of("Maximise", MenuAction::Maximise)
        },
        MenuItem::of("Minimise", MenuAction::Minimise),
        MenuItem::gap(),
    ];
    let mut moving = MenuItem::of("Move", MenuAction::MoveWithKeys);
    moving.hint = MOVE_KEY;
    moving.enabled = floating;
    items.push(moving);
    let mut resizing = MenuItem::of("Resize", MenuAction::ResizeWithKeys);
    resizing.hint = RESIZE_KEY;
    resizing.enabled = floating;
    items.push(resizing);
    let mut above = MenuItem::of("Always on top", MenuAction::ToggleAbove);
    let g = shared.borrow().g.clone();
    above.checked = match client_of(&g, window.id())? {
        Some(client) => client.keep_above()?,
        None => false,
    };
    items.push(above);
    let mut workspaces = MenuItem::of("Move to workspace", MenuAction::Workspaces);
    workspaces.enabled = !fullscreen;
    items.push(workspaces);
    items.push(MenuItem::gap());
    items.push(MenuItem::of("Close", MenuAction::Close));
    Ok(items)
}

/// The list of workspaces for `window`: one each, ticked and disabled for the one it is on.
fn workspace_items(g: &Gnoblin, window: NodeId) -> gnoblin::Result<Vec<MenuItem>> {
    let current = match client_of(g, window)? {
        Some(client) => client.workspace()?.map(|workspace| workspace.id()).transpose()?,
        None => None,
    };
    let mut items = Vec::new();
    for workspace in g.workspaces()?.list()? {
        let id = workspace.id()?;
        let name = workspace.name()?;
        let mut item = MenuItem::of(
            if name.is_empty() { id.clone() } else { name },
            MenuAction::MoveToWorkspace(id.clone()),
        );
        item.checked = current.as_deref() == Some(id.as_str());
        item.enabled = !item.checked;
        items.push(item);
    }
    Ok(items)
}

/// Makes a card of `items` at (`x`, `y`) in the layer, and listens to its rows.
fn build_card(
    shared: &Shared,
    host: &Host,
    layer: &Node,
    which: Which,
    items: Vec<MenuItem>,
    (x, y): (f64, f64),
    listening: &mut Vec<Subscription>,
) -> gnoblin::Result<MenuCard> {
    let height = card_height(&items);
    let card = host.create_node("buffer")?;
    card.set("name", if which == Which::Menu { "menu-card" } else { "menu-list" })?;
    card.set(
        "label",
        items
            .iter()
            .filter(|item| item.action.is_some())
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )?;
    card.set("x", x)?;
    card.set("y", y)?;
    card.set("width", WIDTH)?;
    card.set("height", height)?;
    card.insert_into(layer, None)?;
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&card, move |_, event| -> gnoblin::Result<()> {
            on_card(&shared, which, event);
            Ok(())
        })?);
    }
    let mut rows = Vec::new();
    let mut at = PAD;
    for (index, item) in items.into_iter().enumerate() {
        let node = host.create_node("buffer")?;
        node.set(
            "name",
            if item.action.is_some() {
                "menu-item"
            } else {
                "menu-separator"
            },
        )?;
        node.set("label", item.label.as_str())?;
        node.set("x", 0.0)?;
        node.set("y", at)?;
        node.set("width", WIDTH)?;
        node.set("height", item.height())?;
        node.insert_into(&card, None)?;
        at += item.height();
        if item.action.is_some() {
            let shared = Rc::clone(shared);
            listening.push(host.on_node_event(&node, move |host, event| on_item(&shared, host, which, index, event))?);
        }
        rows.push((item, node));
    }
    Ok(MenuCard {
        card,
        rows,
        selected: None,
    })
}

fn card_height(items: &[MenuItem]) -> f64 {
    items.iter().map(MenuItem::height).sum::<f64>() + 2.0 * PAD
}

/// Opens `window`'s menu at (`x`, `y`), in global coordinates, closing one that is open. With `keyboard` its first item is chosen.
fn show(shared: &Shared, host: &Host, window: &Window, x: f64, y: f64, keyboard: bool) -> gnoblin::Result<()> {
    close(shared);
    if !window.is_alive() || window.is_minimised()? {
        return Ok(());
    }
    let items = items(shared, window)?;
    let screen = output_at(host, x, y).unwrap_or((0.0, 0.0, 1.0e5, 1.0e5));
    let (sx, sy, sw, sh) = screen;
    let height = card_height(&items);
    let left = x.min(sx + sw - WIDTH).max(sx);
    let top = y.min(sy + sh - height).max(sy);

    // The layer covers the output and takes every press outside the cards, and holds the keyboard.
    let layer = host.create_node("node")?;
    layer.set("name", "window-menu")?;
    layer.set("input_mode", "capture")?;
    layer.set("x", sx)?;
    layer.set("y", sy)?;
    layer.set("width", sw)?;
    layer.set("height", sh)?;
    if window.get_bool("secure").unwrap_or(false) {
        layer.set("secure", true)?;
    }
    host.insert_on_top(&layer)?;
    let mut listening = Vec::new();
    {
        let shared = Rc::clone(shared);
        listening.push(host.on_node_event(&layer, move |host, event| on_layer(&shared, host, event))?);
    }
    let mut menu = build_card(
        shared,
        host,
        &layer,
        Which::Menu,
        items,
        (left - sx, top - sy),
        &mut listening,
    )?;
    if keyboard {
        menu.selected = menu.choosable().first().copied();
    }
    let before = seat(host).and_then(|seat| seat.get_node("focus").ok().flatten());
    shared.borrow_mut().open = Some(OpenMenu {
        window: window.id(),
        layer: layer.clone(),
        screen,
        menu,
        list: None,
        hovered: None,
        before,
        listening,
        list_listening: Vec::new(),
    });
    draw_all(shared, Which::Menu)?;
    if let Some(seat) = seat(host) {
        seat.set("focus", layer.id())?;
    }
    host.log(&format!("window-menu: opened for window {}", window.id().0));
    Ok(())
}

/// Closes the open menu and gives the keyboard back.
fn close(shared: &Shared) {
    let Some(open) = shared.borrow_mut().open.take() else {
        return;
    };
    for subscription in open.listening.into_iter().chain(open.list_listening) {
        let _ = subscription.unsubscribe();
    }
    let host = open.layer.gnoblin().clone();
    if let Some(seat) = seat(&host) {
        // The window that had the keyboard gets it back; one that went leaves the focus to the policy.
        let back = open.before.filter(Node::is_alive).map_or(NodeId(0), |node| node.id());
        let _ = seat.set("focus", back);
    }
    let _ = open.layer.destroy();
}

/// Opens the list of workspaces beside the menu's row `index`. With `keyboard` its first item is chosen.
fn open_list(shared: &Shared, host: &Host, index: usize, keyboard: bool) -> gnoblin::Result<()> {
    let (window, layer, screen, card_at, row_y) = {
        let menu = shared.borrow();
        let Some(open) = menu.open.as_ref() else {
            return Ok(());
        };
        if open.list.is_some() {
            drop(menu);
            if keyboard {
                choose_first_in_list(shared)?;
            }
            return Ok(());
        }
        let (item, node) = &open.menu.rows[index];
        if !item.enabled {
            return Ok(());
        }
        (
            open.window,
            open.layer.clone(),
            open.screen,
            (open.menu.card.get_f64("x")?, open.menu.card.get_f64("y")?),
            node.get_f64("y")?,
        )
    };
    let g = shared.borrow().g.clone();
    let items = workspace_items(&g, window)?;
    if items.is_empty() {
        return Ok(());
    }
    // Beside the menu on the right, or on the left when the output ends first; level with the row, inside the output.
    let height = card_height(&items);
    let right = card_at.0 + WIDTH - SUB_OVERLAP;
    let x = if right + WIDTH <= screen.2 {
        right
    } else {
        (card_at.0 - WIDTH + SUB_OVERLAP).max(0.0)
    };
    let y = (card_at.1 + row_y - PAD).min(screen.3 - height).max(0.0);
    let mut listening = Vec::new();
    let list = build_card(shared, host, &layer, Which::List, items, (x, y), &mut listening)?;
    {
        let mut menu = shared.borrow_mut();
        let Some(open) = menu.open.as_mut() else {
            return Ok(());
        };
        open.list = Some(list);
        open.list_listening = listening;
    }
    draw_all(shared, Which::List)?;
    if keyboard {
        choose_first_in_list(shared)?;
    }
    Ok(())
}

fn choose_first_in_list(shared: &Shared) -> gnoblin::Result<()> {
    let first = shared
        .borrow()
        .open
        .as_ref()
        .and_then(|open| open.list.as_ref())
        .and_then(|list| list.choosable().first().copied());
    select(shared, Which::List, first)
}

/// Closes the list of workspaces, if it is open.
fn close_list(shared: &Shared) {
    let (list, listening) = {
        let mut menu = shared.borrow_mut();
        let Some(open) = menu.open.as_mut() else {
            return;
        };
        (open.list.take(), std::mem::take(&mut open.list_listening))
    };
    for subscription in listening {
        let _ = subscription.unsubscribe();
    }
    if let Some(list) = list {
        let _ = list.card.destroy();
    }
}

/// Draws a card and all its rows.
fn draw_all(shared: &Shared, which: Which) -> gnoblin::Result<()> {
    let mut menu = shared.borrow_mut();
    let menu = &mut *menu;
    let look = Look::of(&menu.g);
    let Some(open) = menu.open.as_mut() else {
        return Ok(());
    };
    let Some(card) = (match which {
        Which::Menu => Some(&open.menu),
        Which::List => open.list.as_ref(),
    }) else {
        return Ok(());
    };
    let scale = card.card.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    let height = card.card.get_f64("height")?;
    menu.painter.paint(&card.card, card_view(look), WIDTH, height, scale)?;
    for (index, (item, node)) in card.rows.iter().enumerate() {
        menu.painter.paint(
            node,
            row_view(item, card.selected == Some(index), look),
            WIDTH,
            item.height(),
            scale,
        )?;
    }
    Ok(())
}

/// The card behind the rows.
fn card_view(look: Look) -> Element<'static, (), Theme, Renderer> {
    container(text(""))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(CARD)),
            border: Border {
                color: LINE,
                width: 1.0,
                radius: look.radius.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// One row: a separator line, or the mark, the label and the key hint (or the arrow of a row that opens a list).
fn row_view(item: &MenuItem, selected: bool, look: Look) -> Element<'static, (), Theme, Renderer> {
    if item.action.is_none() {
        return container(
            container(text(""))
                .width(Length::Fill)
                .height(1)
                .style(|_| container::Style {
                    background: Some(Background::Color(LINE)),
                    ..container::Style::default()
                }),
        )
        .padding([4, 8])
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    }
    let hot = selected && item.enabled;
    let color = if !item.enabled {
        OFF
    } else if hot {
        look.hot_text
    } else {
        TEXT
    };
    let mark = if item.checked { "\u{2713}" } else { "" };
    let end = if item.opens_list() { "\u{203a}" } else { item.hint };
    let content = row![
        container(text(mark).size(13).color(color)).width(18),
        container(text(item.label.clone()).size(13).color(color)).width(Length::Fill),
        text(end).size(12).color(if hot { look.hot_text } else { OFF }),
    ]
    .align_y(Vertical::Center);
    container(content)
        .padding([0, 10])
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: hot.then_some(Background::Color(look.hot)),
            border: Border {
                radius: (look.radius / 2.0).into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// Moves the highlight of a card to `index` and draws the two rows that changed.
fn select(shared: &Shared, which: Which, index: Option<usize>) -> gnoblin::Result<()> {
    let mut menu = shared.borrow_mut();
    let menu = &mut *menu;
    let look = Look::of(&menu.g);
    let Some(open) = menu.open.as_mut() else {
        return Ok(());
    };
    let Some(card) = (match which {
        Which::Menu => Some(&mut open.menu),
        Which::List => open.list.as_mut(),
    }) else {
        return Ok(());
    };
    if card.selected == index {
        return Ok(());
    }
    let was = std::mem::replace(&mut card.selected, index);
    let scale = card.card.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    for changed in [was, index].into_iter().flatten() {
        let (item, node) = &card.rows[changed];
        menu.painter.paint(
            node,
            row_view(item, card.selected == Some(changed), look),
            WIDTH,
            item.height(),
            scale,
        )?;
    }
    Ok(())
}

/// The pointer on a card away from its rows, or on the layer: it is on no menu row any more.
fn on_card(shared: &Shared, which: Which, event: &NodeEvent) {
    if which == Which::Menu && matches!(event.kind.as_str(), "enter" | "motion") {
        forget_hover(shared);
    }
}

/// Forgets the row the pointer was on, so coming back onto it opens its list again.
fn forget_hover(shared: &Shared) {
    if let Some(open) = shared.borrow_mut().open.as_mut() {
        open.hovered = None;
    }
}

/// The pointer on an item: it highlights it (and a menu row that opens a list opens it), and a release runs it.
fn on_item(shared: &Shared, host: &Host, which: Which, index: usize, event: &NodeEvent) -> gnoblin::Result<()> {
    match (which, event.kind.as_str()) {
        (Which::Menu, "enter" | "motion") => {
            let (came, opens) = {
                let mut menu = shared.borrow_mut();
                let Some(open) = menu.open.as_mut() else {
                    return Ok(());
                };
                let came = open.hovered != Some(index);
                open.hovered = Some(index);
                (came, open.menu.rows[index].0.opens_list())
            };
            if !came {
                return Ok(());
            }
            select(shared, Which::Menu, Some(index))?;
            if opens {
                open_list(shared, host, index, false)
            } else {
                close_list(shared);
                Ok(())
            }
        }
        (Which::List, "enter" | "motion") => select(shared, Which::List, Some(index)),
        (Which::List, "leave") => select(shared, Which::List, None),
        (_, "release") if event.button == BTN_LEFT => run(shared, host, which, index),
        _ => Ok(()),
    }
}

/// A press on the layer outside the cards closes the menu; keys choose and run items.
fn on_layer(shared: &Shared, host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    match event.kind.as_str() {
        "enter" | "motion" => {
            forget_hover(shared);
            Ok(())
        }
        "press" => {
            close(shared);
            Ok(())
        }
        "key" if event.pressed => on_key(shared, host, &event.key),
        _ => Ok(()),
    }
}

/// A key while the menu is open: the list's keys when it is open, else the menu's.
fn on_key(shared: &Shared, host: &Host, key: &str) -> gnoblin::Result<()> {
    let (which, selected, choosable, opens) = {
        let menu = shared.borrow();
        let Some(open) = menu.open.as_ref() else {
            return Ok(());
        };
        let (which, card) = match open.list.as_ref() {
            Some(list) => (Which::List, list),
            None => (Which::Menu, &open.menu),
        };
        let opens = card
            .selected
            .is_some_and(|at| which == Which::Menu && card.rows[at].0.opens_list());
        (which, card.selected, card.choosable(), opens)
    };
    let position = selected.and_then(|at| choosable.iter().position(|index| *index == at));
    match (which, key) {
        (Which::Menu, "Escape") => {
            close(shared);
            Ok(())
        }
        (Which::List, "Escape" | "Left") => {
            close_list(shared);
            Ok(())
        }
        (_, "Down") if !choosable.is_empty() => {
            let next = position.map_or(0, |at| (at + 1) % choosable.len());
            select(shared, which, Some(choosable[next]))
        }
        (_, "Up") if !choosable.is_empty() => {
            let next = position.map_or(choosable.len() - 1, |at| (at + choosable.len() - 1) % choosable.len());
            select(shared, which, Some(choosable[next]))
        }
        (Which::Menu, "Right" | "Return" | "KP_Enter" | "space") if opens => match selected {
            Some(index) => open_list(shared, host, index, true),
            None => Ok(()),
        },
        (_, "Return" | "KP_Enter" | "space") => match selected {
            Some(index) => run(shared, host, which, index),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// Runs the item at `index` of a card and closes the menu.
fn run(shared: &Shared, host: &Host, which: Which, index: usize) -> gnoblin::Result<()> {
    let (window, item) = {
        let menu = shared.borrow();
        let Some(open) = menu.open.as_ref() else {
            return Ok(());
        };
        let card = match which {
            Which::Menu => &open.menu,
            Which::List => match open.list.as_ref() {
                Some(list) => list,
                None => return Ok(()),
            },
        };
        (open.window, card.rows[index].0.clone())
    };
    if !item.enabled {
        return Ok(());
    }
    let Some(action) = item.action else {
        return Ok(());
    };
    if action == MenuAction::Workspaces {
        return open_list(shared, host, index, false);
    }
    close(shared);
    let (g, std) = {
        let menu = shared.borrow();
        (menu.g.clone(), menu.std.clone())
    };
    let Ok(node) = host.window(window) else {
        return Ok(());
    };
    let Some(client) = client_of(&g, window)? else {
        return Ok(());
    };
    let state = WindowState::get(&std)?;
    match action {
        MenuAction::Maximise => {
            state.maximise(&client)?;
        }
        MenuAction::Restore => {
            // As the std menu did: fullscreen ends, a maximised window floats again, a snapped one goes back where it floated.
            if node.is_fullscreen()? {
                state.leave_fullscreen(&client)?;
            } else if node.is_maximised()? {
                state.unmaximise(&client)?;
            } else {
                ClientState::of(&std, &client)?.unsnap()?;
            }
        }
        MenuAction::Minimise => {
            state.minimise(&client)?;
        }
        MenuAction::MoveWithKeys => reposition(shared, host, &client, false)?,
        MenuAction::ResizeWithKeys => reposition(shared, host, &client, true)?,
        MenuAction::ToggleAbove => {
            // The user's choice: std keeps the window above (a rule's word no longer changes it) and raises it now.
            client.set_keep_above(!client.keep_above()?)?;
        }
        MenuAction::MoveToWorkspace(id) => {
            if let Some(workspace) = g
                .workspaces()?
                .list()?
                .into_iter()
                .find(|workspace| workspace.id().is_ok_and(|held| held == id))
            {
                client.move_to_workspace(&workspace)?;
            }
        }
        MenuAction::Workspaces => {}
        MenuAction::Close => node.close()?,
    }
    Ok(())
}

/// Starts the keyboard move (or with `resize` the resize) of `client`, and shows its hint while it runs.
fn reposition(shared: &Shared, host: &Host, client: &Client, resize: bool) -> gnoblin::Result<()> {
    if resize {
        client.resize_with_keys()?;
    } else {
        client.move_with_keys()?;
    }
    let std = shared.borrow().std.clone();
    let Some(current) = Repositioning::get(&std)?.current()? else {
        // The window was not one the mode takes.
        return Ok(());
    };
    hide_hint(shared);
    let at = current
        .parse::<u64>()
        .ok()
        .and_then(|id| host.window(NodeId(id)).ok())
        .and_then(|window| {
            let (x, y) = (window.get_f64("x").ok()?, window.get_f64("y").ok()?);
            let (w, h) = (window.get_f64("width").ok()?, window.get_f64("height").ok()?);
            output_at(host, x + w / 2.0, y + h / 2.0)
        })
        .map_or((0.0, 0.0), |(x, y, _, _)| (x, y));
    let words = format!(
        "{}: arrow keys, Return to keep it, Escape to cancel",
        if resize { "Resize" } else { "Move" }
    );
    let hint = host.create_node("buffer")?;
    hint.set("name", "reposition-hint")?;
    hint.set("label", words.as_str())?;
    hint.set("input", false)?;
    hint.set("x", at.0 + HINT_AT)?;
    hint.set("y", at.1 + HINT_AT)?;
    hint.set("width", HINT_WIDTH)?;
    hint.set("height", HINT_HEIGHT)?;
    host.insert_on_top(&hint)?;
    let scale = hint.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    {
        let mut menu = shared.borrow_mut();
        let look = Look::of(&menu.g);
        menu.painter
            .paint(&hint, hint_view(words, look), HINT_WIDTH, HINT_HEIGHT, scale)?;
        menu.hint = Some(hint);
    }
    Ok(())
}

/// Takes the keyboard mode's hint away.
fn hide_hint(shared: &Shared) {
    if let Some(hint) = shared.borrow_mut().hint.take() {
        let _ = hint.destroy();
    }
}

/// The keyboard mode's hint: one line on a card.
fn hint_view(words: String, look: Look) -> Element<'static, (), Theme, Renderer> {
    container(text(words).size(14).color(TEXT))
        .padding(8)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(CARD)),
            border: Border {
                radius: look.radius.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}
