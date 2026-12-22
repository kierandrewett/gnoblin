//! A plugin that stands for one with panels of its own: it makes nodes that ask for the blur behind them with tags.
//!
//! It makes four nodes, each named by its `name`, under the root:
//!
//! - `glass`, a `buffer` of a translucent picture, tagged `blur`;
//! - `frosted`, a `buffer` tagged `blur` and `blur-ignore-alpha=0.5`;
//! - `pane`, a plain `node`, tagged `blur`;
//! - `plain`, a `buffer` with no tags.
//!
//! Its block of `config.kdl` can take the tags away from the three that have them, and a saved edit applies at once:
//!
//! ```kdl
//! plugin_glass {
//!     tagged false
//! }
//! ```

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::tree::{Node, Pixels, Value};

/// The side of every picture, in pixels.
const SIDE: u32 = 8;

/// A translucent grey picture: half opaque, premultiplied.
fn rows() -> Vec<u8> {
    [64u8, 64, 64, 128].repeat((SIDE * SIDE) as usize)
}

/// Makes the node `name` of `class` at `x` and holds it in the root.
fn make(g: &Gnoblin, class: &str, name: &str, x: f64) -> gnoblin::Result<Node> {
    let host = g.host();
    let node = host.create_node(class)?;
    node.set("name", name)?;
    node.set("x", x)?;
    node.set("y", 40.0)?;
    node.set("width", 120.0)?;
    node.set("height", 80.0)?;
    node.set("input", false)?;
    if class == "buffer" {
        node.set_pixels(&Pixels {
            width: SIDE,
            height: SIDE,
            rows: &rows(),
            damage: &[],
        })?;
    }
    node.insert_into(&host.root()?, None)?;
    Ok(node)
}

/// Whether `block` leaves the tags on: `tagged false` takes them away.
fn tagged(block: &Block) -> bool {
    block
        .get("tagged")
        .ok()
        .flatten()
        .and_then(|node| node.bool().ok())
        .unwrap_or(true)
}

/// Gives each of `nodes` its tags, or none.
fn tag(nodes: &[(Node, &[&str])], on: bool) -> gnoblin::Result<()> {
    for (node, tags) in nodes {
        let tags: Vec<String> = if on {
            tags.iter().map(|tag| (*tag).to_owned()).collect()
        } else {
            Vec::new()
        };
        node.set("tags", Value::Texts(tags))?;
    }
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let nodes = vec![
        (make(g, "buffer", "glass", 40.0)?, &["blur"][..]),
        (
            make(g, "buffer", "frosted", 200.0)?,
            &["blur", "blur-ignore-alpha=0.5"][..],
        ),
        (make(g, "node", "pane", 360.0)?, &["blur"][..]),
    ];
    make(g, "buffer", "plain", 520.0)?;
    tag(&nodes, tagged(&g.config()?))?;
    g.log("glass: nodes made");
    g.on_config(move |g, block| {
        if let Err(error) = tag(&nodes, tagged(block)) {
            g.log(&format!("glass: {error}"));
        }
    })?;
    Ok(())
}
