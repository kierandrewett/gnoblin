//! Bundled plugin `workspace-slide`: std's `WorkspaceSlideBinding` on a three-finger swipe, which slides to the next or previous
//! workspace with the fingers.
//!
//! To learn from: a std gesture binding in a few lines.
//!
//! Turn it off with `workspace-slide false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{WorkspaceSlideBinding, WorkspaceSlideBindingOptions};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let slide = WorkspaceSlideBinding::new_with(
        &g.objects()?.std()?,
        WorkspaceSlideBindingOptions {
            priority: None,
            trigger: Some("Swipe3".to_owned()),
            travel: None,
            commit: None,
            duration: None,
        },
    )?;
    slide.install()?;
    // The binding releases its object when its handle is dropped; forgotten, it lasts as long as the generation.
    std::mem::forget(slide);
    Ok(())
}
