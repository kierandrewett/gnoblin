//! Bundled plugin `launcher`: Super+space opens std's `Launcher`; Return starts what was typed.
//!
//! Turn it off with `launcher false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::std::Launcher;
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let library = g.objects()?.std()?;
    g.input()?.primary()?.bind_with(
        "Super+space",
        Some(move |_: &Gnoblin, _event| {
            Launcher::open_with(
                &library,
                Some(|g: &Gnoblin, command: String| {
                    let _ = g.spawn([command]);
                    Ok(())
                }),
            )?;
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
