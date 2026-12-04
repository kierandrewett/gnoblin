//! Bundled plugin `window-menu`: the window menu, with Always on top (`WindowMenus`), and moving and resizing a window with the
//! arrow keys (`Repositioning`).
//!
//! - The menu opens from a titlebar's menu button or a right click on it. Its Move and Resize items, Alt+F7 (move) and Alt+F8
//!   (resize) put the focused window in the keyboard mode: the arrow keys move or resize it, Return keeps it, Escape puts it back.
//!   A window the mode does not take (maximised, fullscreen, tiled) is left alone.
//!
//! Turn it off with `window-menu false` in `config.kdl`: the menu, its keys and the keyboard mode go with it.

use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;
use gnoblin::std::{Repositioning, WindowMenus};

/// The keys that move and resize the focused window with the arrow keys.
const MOVE_KEY: &str = "Alt+F7";
const RESIZE_KEY: &str = "Alt+F8";

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    WindowMenus::get(&objects)?.start()?;
    // The menu's Move and Resize and the two keys below need the keyboard mode in the same plugin.
    Repositioning::get(&objects)?.start()?;

    let seat = g.input()?.primary()?;
    for (key, resize) in [(MOVE_KEY, false), (RESIZE_KEY, true)] {
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                if let Some(client) = g.clients()?.focused()? {
                    if resize {
                        client.resize_with_keys()?;
                    } else {
                        client.move_with_keys()?;
                    }
                }
                Ok(true)
            }),
            None,
        )?;
    }
    Ok(())
}
