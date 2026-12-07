//! Bundled plugin `cube`: Super+Ctrl+drag turns the output's workspaces as the faces of a cube, and letting go settles it on
//! the nearest face and shows that workspace.
//!
//! While the button is held the plugin covers the output with a perspective `camera` node, the space its faces turn in. Each
//! workspace is one face, in the order of the workspace list; each face draws that workspace's windows through `view` nodes,
//! so the faces show the windows as they are. The windows of the workspaces the output does not show are made visible
//! under the cover for as long as the cube turns, and hidden again after. A drag across the output's width turns one face:
//! right brings the workspace before into view, left the one after, round the end of the list.
//!
//! ```kdl
//! cube {
//!     fov 50          // the camera's vertical field of view, 10 to 150 degrees
//!     duration 300    // how long it settles on a face, 0 to 5000 ms
//!     depth 0.4       // how far it moves away while it turns, 0 to 4 output widths
//! }
//! ```
//!
//! With reduced motion the cube settles at once. A view draws a window's own rectangle: a titlebar or a shadow drawn
//! outside it is not on the face.
//!
//! To learn from: a perspective space made from a `camera` node, `view` nodes that draw other nodes, and a pointer chord
//! (`bind_pointer`) followed through its drag.
//!
//! Turn it off with `cube false` in `config.kdl`.

mod geometry;
mod settings;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::host::{DragPhase, Effect, EffectKind, Host, LogLevel, Node, NodeId, PointerDrag, Timing, Window};
use gnoblin::std::prelude::*;
use gnoblin::std::{ShowOptions, Workspace, Workspaces};

use geometry::Cube;
use settings::Settings;

/// The chord that turns the cube.
const CHORD: &str = "Super+Ctrl+Button1";
/// The colour behind the cube, and the colour of a face where no window is.
const BEHIND: &str = "#101014";
const FACE: &str = "#26262c";
/// How long the cube takes to move away when the drag starts, in seconds.
const LEAVE: f64 = 0.15;

/// One turn of the cube, from the press to the end of its settling.
struct Spin {
    /// The output it turns on: its node and its rectangle.
    output: NodeId,
    origin: (f64, f64),
    cube: Cube,
    /// The workspaces, one per face, and the place of the one the output showed when the drag started.
    workspaces: Vec<Workspace>,
    from: usize,
    /// The cover behind the cube, the camera, and the faces in the order of `workspaces`.
    behind: Node,
    camera: Node,
    faces: Vec<Node>,
    /// The views on the faces, one per window.
    views: Vec<Node>,
    /// The windows the plugin made visible for the faces, which it hides again.
    revealed: Vec<(Window, usize)>,
    /// Whether the button was let go and the cube is settling.
    settling: bool,
}

#[derive(Default)]
struct State {
    settings: Settings,
    spin: Option<Spin>,
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::default();
    configure(g, &shared, &g.config()?);
    let config = Rc::clone(&shared);
    g.on_config(move |g, block| configure(g, &config, block))?;

    // A host subscription lasts for the life of this generation: dropping it does not unsubscribe.
    let model = g.clone();
    let turning = Rc::clone(&shared);
    g.host().bind_pointer(CHORD, move |host, drag: &PointerDrag| {
        if let Err(error) = follow(host, &model, &turning, drag) {
            host.log_at(LogLevel::Warn, &format!("cube: {error}"));
            finish(host, &turning, None);
        }
    })?;
    let stopping = Rc::clone(&shared);
    g.host().on_shutdown(move |host| finish(host, &stopping, None))?;
    g.log(&format!("cube: {CHORD} drag turns the workspaces"));
    Ok(())
}

/// Reads the plugin's block; each mistake is reported with its place.
fn configure(g: &Gnoblin, shared: &Shared, block: &Block) {
    let (settings, problems) = settings::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    shared.borrow_mut().settings = settings;
}

/// One step of the drag.
fn follow(host: &Host, g: &Gnoblin, shared: &Shared, drag: &PointerDrag) -> gnoblin::Result<()> {
    match drag.phase {
        DragPhase::Start => {
            if shared.borrow().spin.is_some() {
                return Ok(());
            }
            let settings = shared.borrow().settings;
            if let Some(spin) = build(host, g, settings, drag.x, drag.y)? {
                let back = settings.depth * spin.cube.width;
                place(&spin, 0.0, back, Some(LEAVE))?;
                shared.borrow_mut().spin = Some(spin);
            }
        }
        DragPhase::Update => {
            let state = shared.borrow();
            if let Some(spin) = state.spin.as_ref().filter(|spin| !spin.settling) {
                let back = state.settings.depth * spin.cube.width;
                place(spin, spin.cube.turn_for(drag.dx), back, None)?;
            }
        }
        DragPhase::End => {
            let (duration, target) = {
                let mut state = shared.borrow_mut();
                let duration = if reduced_motion(host) {
                    0.0
                } else {
                    state.settings.duration
                };
                let Some(spin) = state.spin.as_mut().filter(|spin| !spin.settling) else {
                    return Ok(());
                };
                spin.settling = true;
                let (faces, turn) = spin.cube.snap(spin.cube.turn_for(drag.dx));
                if duration > 0.0 {
                    place(spin, turn, 0.0, Some(duration / 1000.0))?;
                }
                (duration, spin.cube.before(spin.from, faces))
            };
            if duration > 0.0 {
                let settled = Rc::clone(shared);
                host.after(duration.ceil() as u32, move |host| finish(host, &settled, Some(target)))?;
            } else {
                finish(host, shared, Some(target));
            }
        }
        DragPhase::Cancel => finish(host, shared, None),
    }
    Ok(())
}

/// Builds the cube on the output under `(x, y)`: the cover, the camera and one face per workspace with views of its windows.
/// None when the output shows no workspace or there is only one.
fn build(host: &Host, g: &Gnoblin, settings: Settings, x: f64, y: f64) -> gnoblin::Result<Option<Spin>> {
    let Some((output, rect)) = host
        .outputs()?
        .into_iter()
        .filter_map(|output| Some((output.id(), rect_of(&output)?)))
        .find(|(_, [left, top, width, height])| {
            (*left..left + width).contains(&x) && (*top..top + height).contains(&y)
        })
    else {
        return Ok(None);
    };
    let [left, top, width, height] = rect;
    let objects = g.objects()?.std()?;
    let list = Workspaces::get(&objects)?;
    let workspaces = list.list()?;
    if workspaces.len() < 2 {
        return Ok(None);
    }
    let shown = match list.of_output(output.0)? {
        Some(shown) => Some(shown.id()?),
        None => workspaces
            .iter()
            .find(|workspace| workspace.active().unwrap_or(false))
            .and_then(|workspace| workspace.id().ok()),
    };
    let Some(from) = shown.and_then(|shown| {
        workspaces
            .iter()
            .position(|workspace| workspace.id().is_ok_and(|id| id == shown))
    }) else {
        return Ok(None);
    };
    let cube = Cube {
        faces: workspaces.len(),
        width,
    };

    let behind = host.create_node("node")?;
    let camera = host.create_node("camera")?;
    let mut spin = Spin {
        output,
        origin: (left, top),
        cube,
        workspaces,
        from,
        behind,
        camera,
        faces: Vec::new(),
        views: Vec::new(),
        revealed: Vec::new(),
        settling: false,
    };
    if let Err(error) = furnish(host, g, &mut spin, settings, width, height) {
        hide(&spin, None);
        tear_down(host, &spin);
        return Err(error);
    }
    Ok(Some(spin))
}

/// Writes the cover, the camera and the faces of `spin` and puts them over the output.
fn furnish(
    host: &Host,
    g: &Gnoblin,
    spin: &mut Spin,
    settings: Settings,
    width: f64,
    height: f64,
) -> gnoblin::Result<()> {
    let (x, y) = spin.origin;
    for node in [&spin.behind, &spin.camera] {
        node.set("band", "overlay")?;
        node.set("x", x)?;
        node.set("y", y)?;
        node.set("width", width)?;
        node.set("height", height)?;
    }
    spin.behind.set_effects(&[background(BEHIND)])?;
    // The eye stands where the front face fills the output; the far plane takes the back of the cube pushed away.
    let reach = 2.0 * spin.cube.apothem() + settings.depth * width;
    let eye = (height / 2.0) / (settings.fov.to_radians() / 2.0).tan();
    spin.camera.set("projection", "perspective")?;
    spin.camera.set("fov", settings.fov)?;
    spin.camera.set("near", 1.0)?;
    spin.camera.set("far", eye + reach + width)?;
    host.insert_on_top(&spin.behind)?;
    host.insert_on_top(&spin.camera)?;

    let clients = g.clients()?;
    let list = Workspaces::get(&g.objects()?.std()?)?;
    let ids: Vec<String> = spin
        .workspaces
        .iter()
        .map(|workspace| workspace.id().unwrap_or_default())
        .collect();
    for _ in &spin.workspaces {
        let face = host.create_node("node")?;
        face.set("width", width)?;
        face.set("height", height)?;
        face.set_effects(&[background(FACE)])?;
        face.insert_into(&spin.camera, None)?;
        spin.faces.push(face);
    }
    for window in host.windows()? {
        let Some(client) = clients.get_by_id(&window.id().0.to_string())? else {
            continue;
        };
        let Some(workspace) = list.of_client(&client)? else {
            continue;
        };
        let workspace = workspace.id()?;
        let Some(face) = ids.iter().position(|id| *id == workspace) else {
            continue;
        };
        // A minimised window is not on its workspace's face, as it is not on the workspace when it is shown.
        let Ok(rect) = window.geometry() else {
            continue;
        };
        if window.get_bool("minimised").unwrap_or(false) {
            continue;
        }
        if !window.get_bool("visible").unwrap_or(true) {
            window.set("visible", true)?;
            spin.revealed.push((window.clone(), face));
        }
        let view = host.create_node("view")?;
        view.set("x", rect.x - x)?;
        view.set("y", rect.y - y)?;
        view.set("width", rect.width.round())?;
        view.set("height", rect.height.round())?;
        view.set("source", window.id())?;
        view.insert_into(&spin.faces[face], None)?;
        spin.views.push(view);
    }
    Ok(())
}

fn background(colour: &str) -> Effect {
    let mut effect = Effect::new(EffectKind::Background);
    effect.colour = colour.to_owned();
    effect
}

/// Stands every face of `spin` for a cube turned by `turn` degrees and pushed `back` pixels away, over `seconds` when given.
fn place(spin: &Spin, turn: f64, back: f64, seconds: Option<f64>) -> gnoblin::Result<()> {
    let count = spin.faces.len();
    for (index, face) in spin.faces.iter().enumerate() {
        // The face of the shown workspace is the front one, and the next workspace's face stands on its right.
        let rank = (index + count - spin.from) % count;
        let at = spin.cube.place(rank, turn, back);
        let rotation = vec![0.0, at.rotation, 0.0];
        match seconds {
            Some(seconds) => {
                let timing = eased(seconds);
                face.set_timed("x", at.x, &timing)?;
                face.set_timed("z", at.z, &timing)?;
                face.set_timed("rotation", rotation, &timing)?;
            }
            None => {
                face.set("x", at.x)?;
                face.set("z", at.z)?;
                face.set("rotation", rotation)?;
            }
        }
    }
    Ok(())
}

/// An ease-out curve over `seconds`.
fn eased(seconds: f64) -> Timing {
    let samples = (0..=16)
        .map(|step| {
            let t = f64::from(step) / 16.0;
            1.0 - (1.0 - t).powi(3)
        })
        .collect();
    Timing {
        seconds,
        delay: 0.0,
        tween: None,
        samples,
    }
}

/// Ends the turn: shows the workspace `target` (none leaves the one shown), hides the windows the faces showed that are not on
/// it, and takes the cube away.
fn finish(host: &Host, shared: &Shared, target: Option<usize>) {
    let Some(spin) = shared.borrow_mut().spin.take() else {
        return;
    };
    let mut shown = None;
    if let Some(target) = target.filter(|target| *target != spin.from)
        && let Some(workspace) = spin.workspaces.get(target)
    {
        let options = ShowOptions {
            duration: 0.0,
            progress: 0.0,
            output: Some(spin.output.0),
        };
        match workspace.show_with(&options) {
            Ok(()) => shown = Some(target),
            Err(error) => host.log_at(LogLevel::Warn, &format!("cube: the workspace was not shown: {error}")),
        }
    }
    hide(&spin, shown);
    tear_down(host, &spin);
}

/// Hides again the windows the plugin made visible for the faces, but for those on the workspace at `shown`, the one the
/// output shows now when it is another than before.
fn hide(spin: &Spin, shown: Option<usize>) {
    for (window, face) in &spin.revealed {
        if Some(*face) != shown {
            // A window that closed meanwhile has nothing to hide.
            let _ = window.set("visible", false);
        }
    }
}

/// Destroys the nodes of `spin`.
fn tear_down(host: &Host, spin: &Spin) {
    for node in spin.views.iter().chain(&spin.faces).chain([&spin.camera, &spin.behind]) {
        if let Err(error) = node.destroy() {
            host.log_at(LogLevel::Debug, &format!("cube: a node of the cube: {error}"));
        }
    }
}

/// A node's rectangle: `x`, `y`, `width`, `height`. None when it has no area.
fn rect_of(node: &Node) -> Option<[f64; 4]> {
    let rect = ["x", "y", "width", "height"].map(|key| node.get_f64(key).ok());
    let [Some(x), Some(y), Some(width), Some(height)] = rect else {
        return None;
    };
    (width > 0.0 && height > 0.0).then_some([x, y, width, height])
}

/// Whether the user asked for reduced motion: the seat says so.
fn reduced_motion(host: &Host) -> bool {
    let Ok(root) = host.root() else { return false };
    root.children().ok().into_iter().flatten().any(|node| {
        node.class_name().is_ok_and(|class| class == "seat") && node.get_bool("reduced_motion").unwrap_or(false)
    })
}
