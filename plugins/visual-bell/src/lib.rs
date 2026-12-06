//! Bundled plugin `visual-bell`: a bell an application rings flashes the screen, or the focused window.
//!
//! ```kdl
//! visual-bell true                     // the whole screen
//! visual-bell type="frame-flash"       // the focused window
//! visual-bell {
//!     type "fullscreen-flash"
//! }
//! ```
//!
//! The plugin is opt-in (`gnoblin_kdl::OPT_IN`): with no `visual-bell` section it is off and no bell flashes, as before it was
//! a plugin. `type` is `fullscreen-flash` (every output, the default) or `frame-flash` (the focused window; nothing when no
//! window has focus); a save of the block reloads the plugin. A flash is a white layer at half opacity that fades out over
//! 150 ms; with reduced motion it shows for one frame and goes, with no fade. A bell rung during a flash starts it again.
//! Nothing flashes while the session is locked, so a bell cannot show what the lock hides. `visual-bell false` turns it off.
//!
//! The whole-screen flash is a node of the plugin tree at the `overlay` band, so it covers every bar and panel, the
//! surfaces of the `overlay` layer included; only the popups of layer surfaces (a bar's open menu) stay over it. The
//! window flash stays in the `normal` band over its window, so a bar over the window stays over the flash too.

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::config::{Block, Problem};
use gnoblin::host::Host;
use gnoblin::host::{Node, NodeId, Pixels};
use gnoblin::{Gnoblin, LockState};

/// The opacity a flash starts at.
const PEAK: f64 = 0.5;

/// How long a flash takes to fade out, in milliseconds.
const FADE_MS: u32 = 150;

/// How long a flash with reduced motion stays, in milliseconds: about one frame.
const FRAME_MS: u32 = 16;

/// One white pixel, premultiplied; the compositor stretches it over the node.
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// Where a rung bell flashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flash {
    Fullscreen,
    Frame,
}

/// The flash a `type` names.
fn flash_named(kind: &str) -> Option<Flash> {
    match kind {
        "fullscreen-flash" => Some(Flash::Fullscreen),
        "frame-flash" => Some(Flash::Frame),
        _ => None,
    }
}

/// Where the block says a bell flashes, and the problems in it. A mistake is reported and the whole screen flashes.
fn flash_of(block: &Block) -> (Flash, Vec<Problem>) {
    let mut problems = block.unknown(&["type"]);
    let node = match block.get("type") {
        Ok(Some(node)) => node,
        Ok(None) => return (Flash::Fullscreen, problems),
        Err(problem) => {
            problems.push(problem);
            return (Flash::Fullscreen, problems);
        }
    };
    let flash = match node.string() {
        Ok(kind) => flash_named(kind).unwrap_or_else(|| {
            problems.push(node.problem(format!(
                "`type` is fullscreen-flash or frame-flash, not {kind:?}; the whole screen flashes"
            )));
            Flash::Fullscreen
        }),
        Err(problem) => {
            problems.push(problem);
            Flash::Fullscreen
        }
    };
    (flash, problems)
}

/// The flash on screen: its nodes, and which bell put them there.
#[derive(Default)]
struct Shown {
    nodes: Vec<NodeId>,
    bell: u64,
}

/// A white layer over the rectangle `(x, y, width, height)` of its parent, at the flash's peak.
fn layer(host: &Host, x: f64, y: f64, width: f64, height: f64) -> gnoblin::Result<Node> {
    let node = host.create_node("buffer")?;
    node.set("name", "visual-bell")?;
    node.set("label", "visual bell")?;
    node.set("x", x)?;
    node.set("y", y)?;
    node.set("width", width)?;
    node.set("height", height)?;
    node.set("input", false)?;
    node.set("opacity", PEAK)?;
    node.set_pixels(&Pixels {
        width: 1,
        height: 1,
        rows: &WHITE,
        damage: &[],
    })?;
    Ok(node)
}

/// Flashes where `flash` says, replacing a flash still on screen.
fn ring(host: &Host, model: &Gnoblin, shown: &Rc<RefCell<Shown>>, flash: Flash, bell: u64) -> gnoblin::Result<()> {
    let session = model.session().ok();
    let locked = session
        .and_then(|session| session.status().ok().flatten())
        .is_some_and(|status| status.lock_state.is_some_and(|state| state != LockState::Unlocked));
    if locked {
        return Ok(());
    }
    for id in std::mem::take(&mut shown.borrow_mut().nodes) {
        let _ = host.node(id).destroy();
    }
    let mut nodes = Vec::new();
    match flash {
        Flash::Fullscreen => {
            for output in host.outputs()? {
                let node = layer(
                    host,
                    output.get_f64("x")?,
                    output.get_f64("y")?,
                    output.get_f64("width")?,
                    output.get_f64("height")?,
                )?;
                node.set("band", "overlay")?;
                host.insert_on_top(&node)?;
                nodes.push(node);
            }
        }
        Flash::Frame => {
            let Some(window) = host
                .windows()?
                .into_iter()
                .find(|window| window.is_focused().unwrap_or(false))
            else {
                return Ok(());
            };
            let rect = window.geometry()?;
            let node = layer(host, 0.0, 0.0, rect.width, rect.height)?;
            node.set("placement", "over")?;
            node.insert_into(&window, None)?;
            nodes.push(node);
        }
    }
    let reduced = model
        .appearance()
        .and_then(|appearance| appearance.reduced_motion())
        .unwrap_or(false);
    let ends = if reduced {
        FRAME_MS
    } else {
        for node in &nodes {
            node.set_animated("opacity", 0.0, f64::from(FADE_MS) / 1000.0)?;
        }
        FADE_MS
    };
    {
        let mut shown = shown.borrow_mut();
        shown.nodes = nodes.iter().map(Node::id).collect();
        shown.bell = bell;
    }
    let shown = Rc::clone(shown);
    host.after(ends, move |host| {
        let mut shown = shown.borrow_mut();
        if shown.bell == bell {
            for id in std::mem::take(&mut shown.nodes) {
                let _ = host.node(id).destroy();
            }
        }
    })?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (flash, problems) = flash_of(&g.config()?);
    for problem in &problems {
        g.host().report_config(problem);
    }
    let shown = Rc::new(RefCell::new(Shown::default()));
    let model = g.clone();
    let session = g.session()?;
    session
        .on_bell(move |g, _, bell| {
            if let Err(error) = ring(g.host(), &model, &shown, flash, bell) {
                g.log(&format!("visual-bell: the flash failed: {error}"));
            }
        })?
        .keep();
    g.log(&format!("visual-bell: {flash:?} flash"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Flash, flash_named};

    /// The failure this prevents: a `type` flashes somewhere other than the user chose, or a typo is taken for a flash.
    #[test]
    fn each_type_names_its_flash_and_nothing_else_is_one() {
        assert_eq!(flash_named("fullscreen-flash"), Some(Flash::Fullscreen));
        assert_eq!(flash_named("frame-flash"), Some(Flash::Frame));
        assert_eq!(flash_named("frame"), None);
        assert_eq!(flash_named(""), None);
    }
}
