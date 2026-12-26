//! A std plugin for the binding tests: `Super+Button1` moves the window under the pointer, `Alt+Button3` resizes it by the nearest side,
//! and `Super+Button2` is a drag binding of the plugin's own that raises the window it landed on and counts what it was told.

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{MoveBinding, ResizeBinding, ResizeGrip, WindowState};
use gnoblin::{BindingEvent, BindingOptions, BindingPhase, Gnoblin};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::stdlib::Result<()> {
    let objects = g.objects()?.std()?;
    // The move test drags past the screen's edges to see the window held in: edge tiling, on by default, would tile it.
    WindowState::get(&objects)?.set_edge_tiling(false)?;
    let moving = MoveBinding::new(&objects)?;
    moving.install()?;
    std::mem::forget(moving);
    let resizing = ResizeBinding::new(&objects)?;
    resizing.set_trigger("Alt+MouseRight+Drag")?;
    resizing.set_grip(ResizeGrip::Nearest)?;
    resizing.install()?;
    std::mem::forget(resizing);

    // The plugin's own drag: asked to start only past ten pixels, told where the press was, and it raises the window it started on.
    let context = g.input()?.primary()?;
    context.bind_with(
        "Super+MouseMiddle+Drag",
        Some(|g: &Gnoblin, event: BindingEvent| {
            let position = (event.position.x, event.position.y);
            match event.phase {
                Some(BindingPhase::Start) => {
                    let Some(client) = &event.client else {
                        return Ok(false);
                    };
                    g.log(&format!(
                        "raiser start {} at {},{} local {:?}",
                        client.id()?,
                        position.0,
                        position.1,
                        event.local_position.as_ref().map(|p| (p.x, p.y))
                    ));
                    let _ = client.raise();
                }
                Some(BindingPhase::Update) => {
                    if event.client.is_some() {
                        g.log(&format!("raiser update {},{}", position.0, position.1));
                    }
                }
                Some(BindingPhase::End) => {
                    if event.client.is_some() {
                        g.log("raiser end");
                    }
                }
                Some(BindingPhase::Cancel) if event.client.is_some() => g.log("raiser cancel"),
                Some(BindingPhase::Cancel) | None => {}
            }
            Ok(true)
        }),
        Some(&BindingOptions {
            threshold: Some(10.0),
            ..BindingOptions::default()
        }),
    )?;
    g.log("bindings plugin is running");
    Ok(())
}
