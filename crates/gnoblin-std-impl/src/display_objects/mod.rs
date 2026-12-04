//! The classes of `display.toml`: output profiles, displays, viewports and the manager that keeps the lists of them.
//!
//! The removed TypeScript library's displays and display manager were the reference. The model and the reconciling were ported before
//! the object protocol existed (`displays.rs`, and the std table's `profile_*` and `display_*` functions in `display_api.rs`), so these
//! classes and those functions see one set of profiles and displays. What this module adds is the objects: a
//! name for each of them that a plugin holds, the checks of what a plugin writes (with the words the TypeScript checks used), the state of a
//! viewport, and the signals the library tells the manager.
//!
//! A profile, a display and a viewport are names for what the library keeps. Asking again for the same one gives the same object. The
//! library makes a display for every output no display of the plugin presents, and makes its object, and its viewport's, when a plugin asks.
//!
//! The library starts the desktop when the manager is made or a display or a profile is changed (`events::open`): a display is where its
//! output is, so the outputs, the desks and the default workspace come with the first call, as they come with `open` of the table.

mod display;
mod lists;
mod manager;
mod profile;
mod viewport;

use std::rc::Rc;

use gnoblin_core::host::LogLevel;
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::Builder;
use gnoblin_object::{Fail, Obj, Res, Val};
use gnoblin_std_abi as abi;

use crate::displays::Hid;
use crate::error::Res as StdRes;
use crate::generation::Kind;
use crate::object::with_lib;
use crate::scene::CameraState;
use crate::state::{NodeId, Notice, State, Std};

// The object of each profile, display and viewport a plugin was given, the manager, the root lists `displays` and `output_profiles`, and
// the outputs each display presented when its object was last told are kept in the generation's record (`generation/`).

/// Which of the root lists an object is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ListKind {
    Displays,
    Profiles,
}

impl ListKind {
    /// The class of the list's one object in the generation's record.
    fn kind(self) -> Kind {
        match self {
            ListKind::Displays => Kind::DisplayList,
            ListKind::Profiles => Kind::ProfileList,
        }
    }
}

/// Runs `work` over the library's state as its desktop, for a change.
pub(super) fn edit<R>(ctx: GnoblinCtx, work: impl FnOnce(&mut State) -> StdRes<R>) -> Res<R> {
    crate::events::open(ctx).map_err(Fail::from)?;
    crate::table::mutate(ctx, work).map_err(Fail::from)
}

/// Runs `work` over the library's state as its desktop, to read.
pub(super) fn look<R>(ctx: GnoblinCtx, work: impl FnOnce(&State) -> StdRes<R>) -> Res<R> {
    crate::events::open(ctx).map_err(Fail::from)?;
    crate::table::read(ctx, work).map_err(Fail::from)
}

/// Tells the objects of the library what a notice says happened, from the next turn: the lists changed or a display presents other
/// outputs, the compositor answered a request, the library has a sentence for the plugin's diagnostics. Every generation that shares the
/// library's state hears it in the objects it holds. It runs outside any borrow of the state, as the delivery of the notice to the
/// table's listeners does.
pub(crate) fn announce(std: &Std, notice: &Notice) {
    if notice.kind == abi::STD_EVENT_NOTE {
        // The sentence is a notice for the diagnostics whatever a plugin uses; a plugin that holds the display manager hears it as
        // `noted` too.
        std.g().log_at(LogLevel::Notice, &notice.text);
    }
    let generations = crate::generation::sharing(std);
    if notice.kind == abi::STD_EVENT_DISPLAYS {
        changed_outputs(std, &generations);
    }
    for generation in generations {
        let ctx = generation.ctx();
        let manager = generation.objects.get(Kind::DisplayManager, 0);
        let tell = |obj: Obj, signal: &str, fields: Vec<Val>| {
            let _ = with_lib(|lib| lib.with_cx(ctx, obj, |cx| cx.emit(signal, fields)));
        };
        match notice.kind {
            abi::STD_EVENT_DISPLAYS => {
                if let Some(manager) = manager {
                    tell(manager, "changed", Vec::new());
                }
                for kind in [ListKind::Displays, ListKind::Profiles] {
                    if let Some(list) = generation.objects.get(kind.kind(), 0) {
                        tell(list, "changed", Vec::new());
                    }
                }
            }
            abi::STD_EVENT_APPLIED => {
                if let Some(manager) = manager {
                    tell(
                        manager,
                        "applied",
                        vec![Val::Uint(notice.member), Val::Text(notice.text.clone())],
                    );
                }
            }
            abi::STD_EVENT_NOTE => {
                if let Some(manager) = manager {
                    tell(manager, "noted", vec![Val::Text(notice.text.clone())]);
                }
            }
            _ => {}
        }
    }
}

/// Tells each display object, in each generation, whose outputs changed since that generation's object was last told.
fn changed_outputs(std: &Std, generations: &[Rc<crate::generation::GenerationRecord>]) {
    let now: Vec<(Hid, Vec<NodeId>)> = {
        let st = std.st.borrow();
        st.disp
            .display_list
            .iter()
            .map(|hid| (*hid, st.display_outputs(*hid)))
            .collect()
    };
    for generation in generations {
        let changed: Vec<Obj> = {
            let mut told = generation.told.borrow_mut();
            let mut changed = Vec::new();
            for (hid, outputs) in &now {
                if told.get(hid) != Some(outputs) {
                    told.insert(*hid, outputs.clone());
                    if let Some(obj) = generation.objects.get(Kind::Display, *hid) {
                        changed.push(obj);
                    }
                }
            }
            changed
        };
        let ctx = generation.ctx();
        for obj in changed {
            let _ = with_lib(|lib| lib.with_cx(ctx, obj, |cx| cx.changed("outputs")));
        }
    }
}

/// The sentence a camera on a viewport earns, when it asks for what the library cannot draw.
const CAMERA3D_NOTICE: &str = "not applied: camera3d (needs a projected workspace)";
const CAMERA2D_NOTICE: &str = "not applied: camera2d zoom, position and rotation (windows sit under the tree root: there is no per-display root to transform)";
const COLOR_NOTICE: &str =
    "not applied: viewport.clear_color (the compositor has no background colour behind a workspace)";

/// Called each turn after the layout pass: says what the cameras and colours of the displays' viewports ask of a renderer that has none.
/// Each sentence is told once for the generation.
pub(crate) fn frame(std: &Rc<Std>) {
    let (ctx, viewports): (GnoblinCtx, Vec<(Option<Obj>, bool)>) = {
        let st = std.st.borrow();
        if st.disp.viewports.is_empty() {
            return;
        }
        let viewports = st
            .disp
            .display_list
            .iter()
            .filter_map(|hid| st.disp.displays.get(hid).and_then(|rec| rec.viewport))
            .filter_map(|vid| st.disp.viewports.get(&vid))
            .map(|rec| (rec.camera, rec.clear_color != "#000000"))
            .collect();
        (st.ctx, viewports)
    };
    let mut told = Vec::new();
    for (camera, colored) in viewports {
        match camera.and_then(|obj| crate::scene::camera_state(ctx, obj)) {
            Some(CameraState::Projected) => told.push(CAMERA3D_NOTICE),
            Some(CameraState::Flat { identity: false }) => told.push(CAMERA2D_NOTICE),
            _ => {}
        }
        if colored {
            told.push(COLOR_NOTICE);
        }
    }
    let mut st = std.st.borrow_mut();
    for text in told {
        st.note(text.to_owned());
    }
}

/// Implements the classes of the display module.
pub(crate) fn register(builder: &mut Builder) {
    profile::register(builder);
    viewport::register(builder);
    display::register(builder);
    manager::register(builder);
    lists::register(builder);
}
