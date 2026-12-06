//! Bundled plugin `window-state`: std's `WindowState` answers what a window asks for (maximise, minimise, fullscreen, close,
//! move, resize), std's `FocusPolicy` moves the keyboard (a new window takes the focus, a click gives it, as the `window-management`
//! focus settings say), and Super+Shift+H brings back the newest minimised window.
//!
//! A minimised window is hidden completely; with no taskbar, Super+Shift+H is the way back. Pressed again, it brings back the next
//! one.
//!
//! To learn from: starting std's window policies (`WindowState`, `FocusPolicy`) and adding one key of its own.
//!
//! Turn it off with `window-state false` in `config.kdl`: windows then take no focus by policy and their requests are not answered.

use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;
use gnoblin::std::{FocusPolicy, WindowState};

/// The key that brings a minimised window back.
const RESTORE_KEY: &str = "Super+Shift+H";

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    WindowState::get(&objects)?.start()?;
    FocusPolicy::get(&objects)?.start()?;

    g.input()?.primary()?.bind_with(
        RESTORE_KEY,
        Some(|g: &Gnoblin, _event| {
            let minimised = g
                .host()
                .windows()?
                .into_iter()
                .rev()
                .find(|window| window.is_minimised().unwrap_or(false));
            if let Some(window) = minimised {
                window.set_minimised(false)?;
                window.focus()?;
            }
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
