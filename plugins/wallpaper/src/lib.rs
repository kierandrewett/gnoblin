//! Bundled plugin `wallpaper` (opt-in): a picture or a colour under the windows of every output.
//!
//! ```kdl
//! wallpaper {
//!     image "~/Pictures/hills.jpg"    // png, jpeg or webp; none: the colour alone
//!     mode "fill"                     // fill, fit, centre or tile
//!     colour "#1e1e2e"                // round a fitted or centred picture, and under a translucent one
//!     output "HDMI-A-1" {             // one output's own look; the keys it leaves out are the block's
//!         image "~/Pictures/tile.png"
//!         mode "tile"
//!     }
//! }
//! ```
//!
//! Each output gets one `buffer` node at the `background` band: over the surfaces of the background layer (a wallpaper client)
//! and under everything else, so the windows, the bars and the desktop's own nodes are drawn over it. It takes no input. The
//! picture is made at the output's own composed pixels (`effective_scale`, or the node's `buffer_scale` once the compositor
//! publishes it), shrunk evenly only when it passes the tree's limit on a picture. A saved change of the block applies at
//! once (`on_config`), and an output that comes, goes, moves or changes its size or scale is painted again.
//!
//! Gnoblin draws no UI: the plugin decodes and scales the picture itself (the `image` crate, on the CPU) and hands the
//! compositor the pixels. The decoded picture is kept for [`FORGET_MS`] after a paint, which is long enough for the repaints that
//! follow one, and dropped then, so a later paint (a change of the block or of the outputs) reads the file again. A picture that
//! cannot be read is logged with its path and the error, and that output shows the colour.
//!
//! The plugin is opt-in (`gnoblin_kdl::OPT_IN`): with no `wallpaper` section it is off. `wallpaper false` turns it off.

mod config;
mod picture;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::tree::{Node, Pixels};
use gnoblin::{Gnoblin, Host, LogLevel};
use image::DynamicImage;

use config::{Look, Settings};

/// What the screen properties that change a picture are called.
const SCREEN_PROPERTIES: [&str; 6] = ["x", "y", "width", "height", "effective_scale", "enabled"];

/// How long a burst of output changes (a mode switch moves, resizes and rescales at once) is waited out before painting.
const SETTLE_MS: u32 = 30;

/// How long the decoded picture is kept after a paint: a paint is usually followed within moments by another (the node's
/// `buffer_scale` arrives once the compositor has placed it), and the next one reuses the picture instead of decoding again.
const FORGET_MS: u32 = 2000;

/// A picture file as the plugin last read it.
#[derive(Clone)]
enum Picture {
    Read(Rc<DynamicImage>),
    /// It could not be read; the error was logged once.
    Unreadable,
}

/// Whether a paint of every output is waiting out a burst of changes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repaint {
    Idle,
    /// A timer of [`SETTLE_MS`] will paint.
    Waiting,
}

/// What the plugin keeps.
struct Wallpaper {
    settings: Settings,
    /// The picture files read since the block last changed, by path as written. A decoded picture is dropped [`FORGET_MS`] after
    /// the last paint; an unreadable one stays, so its error is logged once.
    pictures: HashMap<String, Picture>,
    /// The node of each output, by the output's node id.
    nodes: HashMap<u64, Node>,
    repaint: Repaint,
    /// How many times every output has been painted; a timer that drops the decoded pictures does so only if none came since.
    painted: u64,
}

type Shared = Rc<RefCell<Wallpaper>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let settings = read(g, &g.config()?);
    let shared: Shared = Rc::new(RefCell::new(Wallpaper {
        settings,
        pictures: HashMap::new(),
        nodes: HashMap::new(),
        repaint: Repaint::Idle,
        painted: 0,
    }));
    let host = g.host();
    paint_all(&shared, host);
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            let settings = read(g, block);
            {
                let mut wallpaper = shared.borrow_mut();
                wallpaper.settings = settings;
                wallpaper.pictures.clear();
            }
            paint_all(&shared, g.host());
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        g.on_output_connected(move |g, _| schedule(&shared, g.host()))?.keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_output_disconnected(move |g, _| schedule(&shared, g.host()))?
            .keep();
    }
    for property in SCREEN_PROPERTIES {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("screen", property, move |host, _, _| schedule(&shared, host))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("buffer", "buffer_scale", move |host, node, _| {
            let ours = shared.borrow().nodes.values().any(|ours| ours.id() == node.id());
            if ours {
                schedule(&shared, host);
            }
        })?;
    }
    Ok(())
}

/// The settings of `block`; every mistake is logged with its place.
fn read(g: &Gnoblin, block: &Block) -> Settings {
    let (settings, problems) = config::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    settings
}

/// Paints every output once the burst of changes this one belongs to is over.
fn schedule(shared: &Shared, host: &Host) {
    if std::mem::replace(&mut shared.borrow_mut().repaint, Repaint::Waiting) == Repaint::Waiting {
        return;
    }
    let waiting = Rc::clone(shared);
    let timer = host.after(SETTLE_MS, move |host| {
        waiting.borrow_mut().repaint = Repaint::Idle;
        paint_all(&waiting, host);
    });
    if let Err(error) = timer {
        shared.borrow_mut().repaint = Repaint::Idle;
        host.log_at(
            LogLevel::Warn,
            &format!("wallpaper: the repaint could not be timed: {error}"),
        );
    }
}

/// Paints every output that is on and takes away the nodes of outputs that went or are off.
fn paint_all(shared: &Shared, host: &Host) {
    let outputs = match host.outputs() {
        Ok(outputs) => outputs,
        Err(error) => {
            host.log_at(
                LogLevel::Warn,
                &format!("wallpaper: the outputs could not be read: {error}"),
            );
            return;
        }
    };
    let mut kept = Vec::new();
    for output in &outputs {
        if !output.get_bool("enabled").unwrap_or(true) {
            continue;
        }
        match paint(shared, host, output) {
            Ok(()) => kept.push(output.id().0),
            Err(error) => host.log_at(
                LogLevel::Warn,
                &format!("wallpaper: an output was not painted: {error}"),
            ),
        }
    }
    let gone: Vec<Node> = {
        let mut wallpaper = shared.borrow_mut();
        let ids: Vec<u64> = wallpaper
            .nodes
            .keys()
            .copied()
            .filter(|id| !kept.contains(id))
            .collect();
        ids.iter().filter_map(|id| wallpaper.nodes.remove(id)).collect()
    };
    for node in gone {
        let _ = node.destroy();
    }
    forget_later(shared, host);
}

/// Paints one output: its node at the output's place, under everything, with the picture its look says.
fn paint(shared: &Shared, host: &Host, output: &Node) -> gnoblin::Result<()> {
    let connector = output.get_text("connector").unwrap_or_default();
    let name = output.get_text("name").unwrap_or_default();
    let look = shared.borrow().settings.look_for(&connector, &name);
    let (x, y, width, height) = (
        output.get_f64("x")?,
        output.get_f64("y")?,
        output.get_f64("width")?,
        output.get_f64("height")?,
    );
    if width <= 0.0 || height <= 0.0 {
        return Ok(());
    }
    let label = if connector.is_empty() { &name } else { &connector };
    let node = host.adopt_node("buffer", &format!("wallpaper {label}"))?.node;
    node.set("x", x)?;
    node.set("y", y)?;
    node.set("width", width)?;
    node.set("height", height)?;
    node.set("band", "background")?;
    node.set("input", false)?;
    node.set("label", describe(&look).as_str())?;
    node.insert_into(&host.root()?, Some(0))?;
    shared.borrow_mut().nodes.insert(output.id().0, node.clone());

    let scale = node
        .get_f64("buffer_scale")
        .unwrap_or(1.0)
        .max(output.get_f64("effective_scale").unwrap_or(1.0));
    let (pixel_width, pixel_height) = picture::pixel_size(width, height, scale);
    let image = look.image.as_deref().and_then(|path| picture_at(shared, host, path));
    let rows = picture::compose(image.as_deref(), look.mode, look.colour, pixel_width, pixel_height);
    node.set_pixels(&Pixels {
        width: pixel_width,
        height: pixel_height,
        rows: &rows,
        damage: &[],
    })?;
    Ok(())
}

/// What the node's label says of `look`: the picture and the mode, or the colour.
fn describe(look: &Look) -> String {
    let [red, green, blue] = look.colour;
    match &look.image {
        Some(image) => format!("wallpaper {image} ({:?}) on #{red:02x}{green:02x}{blue:02x}", look.mode),
        None => format!("wallpaper #{red:02x}{green:02x}{blue:02x}"),
    }
}

/// Drops the decoded pictures [`FORGET_MS`] from now, unless another paint has been made by then (that one needs them again).
fn forget_later(shared: &Shared, host: &Host) {
    let generation = {
        let mut wallpaper = shared.borrow_mut();
        wallpaper.painted += 1;
        wallpaper.painted
    };
    let waiting = Rc::clone(shared);
    let timer = host.after(FORGET_MS, move |_| {
        let mut wallpaper = waiting.borrow_mut();
        if wallpaper.painted == generation {
            forget_decoded(&mut wallpaper.pictures);
        }
    });
    if let Err(error) = timer {
        host.log_at(
            LogLevel::Warn,
            &format!("wallpaper: the decoded picture could not be timed out: {error}"),
        );
        forget_decoded(&mut shared.borrow_mut().pictures);
    }
}

/// Drops the decoded pictures, keeping the unreadable marks so a bad file is logged once per block.
fn forget_decoded(pictures: &mut HashMap<String, Picture>) {
    pictures.retain(|_, picture| matches!(picture, Picture::Unreadable));
}

/// The picture at `path` (`~/` is the home directory), decoded once and shared by the outputs that use it until [`forget_later`]
/// drops it. One that cannot be read is logged once and remembered until the block changes.
fn picture_at(shared: &Shared, host: &Host, path: &str) -> Option<Rc<DynamicImage>> {
    let known = shared.borrow().pictures.get(path).cloned();
    let picture = known.unwrap_or_else(|| {
        let file = expand(path);
        let read = match image::open(&file) {
            Ok(image) => Picture::Read(Rc::new(image)),
            Err(error) => {
                host.log_at(
                    LogLevel::Warn,
                    &format!(
                        "wallpaper: {} could not be read ({error}); the colour shows instead",
                        file.display()
                    ),
                );
                Picture::Unreadable
            }
        };
        shared.borrow_mut().pictures.insert(path.to_owned(), read.clone());
        read
    });
    match picture {
        Picture::Read(image) => Some(image),
        Picture::Unreadable => None,
    }
}

/// `path` with a leading `~/` replaced by the home directory.
fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_decoded_keeps_only_the_unreadable_marks() {
        let mut pictures = HashMap::new();
        pictures.insert(
            "a.png".to_owned(),
            Picture::Read(Rc::new(DynamicImage::new_rgba8(1, 1))),
        );
        pictures.insert("b.png".to_owned(), Picture::Unreadable);
        forget_decoded(&mut pictures);
        assert_eq!(pictures.len(), 1);
        assert!(matches!(pictures.get("b.png"), Some(Picture::Unreadable)));
    }
}
