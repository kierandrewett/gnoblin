//! Bundled plugin `window-frames`: std's `Decorations`, a titlebar and the eight edge and corner resize handles on every window.
//!
//! The titlebar's menu button opens the window menu of the `window-menu` plugin when it runs. Turn it off with
//! `window-frames false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::std::Decorations;
use gnoblin::std::prelude::*;

/// How far outside a window's edges its resize handles reach, in pixels.
const RESIZE_REACH: f64 = 6.0;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let decorations = Decorations::get(&objects)?;
    decorations.set_resize_handles(RESIZE_REACH)?;
    decorations.start()?;
    Ok(())
}
