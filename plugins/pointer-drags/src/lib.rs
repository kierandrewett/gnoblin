//! Bundled plugin `pointer-drags`: Super+drag moves a window (`MoveBinding`, which snaps to the output's edges when
//! `edge-tiling` is on) and Super+right-drag resizes it (`ResizeBinding`).
//!
//! To learn from: starting the std library's ready-made bindings in a few lines.
//!
//! Turn it off with `pointer-drags false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{MoveBinding, MoveBindingOptions, ResizeBinding, ResizeBindingOptions};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    // A binding releases its object when its handle is dropped, so each is forgotten: it then lasts as long as the generation.
    let moving = MoveBinding::new_with(
        &objects,
        MoveBindingOptions {
            priority: None,
            trigger: None,
            snap: None,
            snap_margin: None,
        },
    )?;
    moving.install()?;
    std::mem::forget(moving);
    let resizing = ResizeBinding::new_with(
        &objects,
        ResizeBindingOptions {
            priority: None,
            trigger: None,
            grip: None,
        },
    )?;
    resizing.install()?;
    std::mem::forget(resizing);
    Ok(())
}
