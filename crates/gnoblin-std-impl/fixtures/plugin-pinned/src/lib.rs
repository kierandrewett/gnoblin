//! A plugin that stands for a window-frame plugin whose bar is painted for the window's width.
//!
//! Over every window it puts a `buffer` named `pinned-bar`, magenta and 24 pixels high, above the window's top edge, and tells the
//! window's layout it took that room. The bar keeps to the window's left and right edges (`pin`) and says its picture is painted for
//! its width (`repaint_on_resize`), so the window's new size waits for a picture of that size. The plugin paints one for each width
//! the window takes.
//!
//! Its block of `config.kdl` can stop the painting after the first picture, as a plugin that is too slow does:
//!
//! ```kdl
//! pinned {
//!     paints false
//! }
//! ```

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientState, FrameInset};
use gnoblin::tree::{Node, NodeId, Pixels, Value, Window};
use gnoblin::{Client, Gnoblin, Host};

/// The bar's height, in logical pixels.
const BAR_HEIGHT: u32 = 24;

/// Magenta, which is the same in any order of the colour bytes, fully opaque.
const MAGENTA: [u8; 4] = [255, 0, 255, 255];

/// The bar of each window, and whether the plugin paints a picture for each new width.
struct Bars {
    g: Gnoblin,
    std: gnoblin::stdlib::Objects,
    bars: HashMap<NodeId, Node>,
    /// The windows whose layout was told the bar's room.
    inset: HashSet<NodeId>,
    paints: bool,
}

type Shared = Rc<RefCell<Bars>>;

/// Whether `block` leaves the painting on: `paints false` stops it.
fn paints(block: &gnoblin::config::Block) -> bool {
    block
        .get("paints")
        .ok()
        .flatten()
        .and_then(|node| node.bool().ok())
        .unwrap_or(true)
}

/// Paints `bar` for a window `width` logical pixels wide.
fn paint(bar: &Node, width: f64) -> gnoblin::Result<()> {
    let width = width.round().max(1.0) as u32;
    let rows = MAGENTA.repeat((width * BAR_HEIGHT) as usize);
    bar.set_pixels(&Pixels {
        width,
        height: BAR_HEIGHT,
        rows: &rows,
        damage: &[],
    })?;
    Ok(())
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

/// Gives the window a bar, painted for its width now, and tells its layout the room the bar takes above it.
fn adopt(shared: &Shared, host: &Host, window: &Window) -> gnoblin::Result<()> {
    if shared.borrow().bars.contains_key(&window.id()) {
        return Ok(());
    }
    let bar = host.create_node("buffer")?;
    bar.set("name", "pinned-bar")?;
    bar.set("placement", "frame")?;
    bar.set("y", -f64::from(BAR_HEIGHT))?;
    bar.set("height", f64::from(BAR_HEIGHT))?;
    bar.set("input", false)?;
    bar.set("pin", Value::Texts(vec!["left".to_owned(), "right".to_owned()]))?;
    bar.set("pin_offset", vec![0.0; 4])?;
    bar.set("repaint_on_resize", true)?;
    paint(&bar, window.get_f64("width")?)?;
    bar.insert_into(window, None)?;
    shared.borrow_mut().bars.insert(window.id(), bar);
    make_room(shared, window.id())
}

/// Tells the window's layout the room the bar takes above it, once its client is in the model.
fn make_room(shared: &Shared, id: NodeId) -> gnoblin::Result<()> {
    let (g, std) = {
        let bars = shared.borrow();
        if bars.inset.contains(&id) {
            return Ok(());
        }
        (bars.g.clone(), bars.std.clone())
    };
    let Some(client) = client_of(&g, id)? else {
        return Ok(());
    };
    ClientState::of(&std, &client)?.set_inset(&FrameInset {
        top: f64::from(BAR_HEIGHT),
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })?;
    shared.borrow_mut().inset.insert(id);
    Ok(())
}

/// The window's width changed: the bar gets a picture of it, unless the plugin is set not to paint.
fn resized(shared: &Shared, host: &Host, id: NodeId) -> gnoblin::Result<()> {
    let window = host.window(id)?;
    if !shared.borrow().bars.contains_key(&id) {
        return adopt(shared, host, &window);
    }
    {
        let bars = shared.borrow();
        if bars.paints
            && let Some(bar) = bars.bars.get(&id)
        {
            paint(bar, window.get_f64("width")?)?;
        }
    }
    make_room(shared, id)
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let shared: Shared = Rc::new(RefCell::new(Bars {
        g: g.clone(),
        std: g.objects()?.std()?,
        bars: HashMap::new(),
        inset: HashSet::new(),
        paints: paints(&g.config()?),
    }));
    {
        let shared = Rc::clone(&shared);
        host.on_node_created("window", move |host, node| resized(&shared, host, node.id()))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_node_destroyed("window", move |_, node| {
            shared.borrow_mut().bars.remove(&node.id());
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("window", "width", move |host, node, _| {
            resized(&shared, host, node.id())
        })?;
    }
    for window in host.windows()? {
        adopt(&shared, host, &window)?;
    }
    g.log("pinned: bars ready");
    Ok(())
}
