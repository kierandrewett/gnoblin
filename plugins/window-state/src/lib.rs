//! Bundled plugin `window-state`: std's `WindowState` answers what a window asks for (maximise, minimise, fullscreen, close,
//! move, resize, a click on its own titlebar), std's `FocusPolicy` moves the keyboard (a new window takes the focus, a click gives
//! it), and Super+Shift+H brings back the newest minimised window.
//!
//! Its block of `config.kdl` holds the window management settings: focus (`focus-mode`, `focus-new-windows`,
//! `focus-change-on-pointer-rest`), raising (`raise-on-click`, `auto-raise`, `auto-raise-delay`), titlebar clicks
//! (`action-double-click-titlebar`, `action-middle-click-titlebar`, `action-right-click-titlebar`), drags (`edge-tiling`) and the
//! motion of maximise and unmaximise (`maximize-motion`, `maximize-duration`, `maximize-easing`). The
//! plugin gives them to std (`FocusPolicy.settings` and the `WindowState` properties), where
//! every plugin reads the same values: the titlebars `window-frames` draws, the drags of `pointer-drags`. A saved change applies at
//! once (`on_config`); a key with a mistake is logged with its file and line and keeps its default.
//!
//! A minimised window is hidden completely; with no taskbar, Super+Shift+H is the way back. Pressed again, it brings back the next
//! one.
//!
//! It exports functions for the window that has the keyboard, which a `call` shortcut binds to keys (`exports`): close, maximise,
//! fullscreen, minimise, keep above, sticky, snap to a half, a quarter or all of the work area, restore and centre. It holds which
//! windows are sticky: `window-rules` gives its rules' word through `window-state::sticky-rule`, and the sticky key wins over it.
//!
//! To learn from: starting std's window policies (`WindowState`, `FocusPolicy`), reading a block of `config.kdl` and adding one key
//! of its own.
//!
//! Turn it off with `window-state false` in `config.kdl`: windows then take no focus by policy and their requests are not answered.

mod exports;
mod settings;

use gnoblin::config::Block;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{FocusPolicy, WindowState};
use gnoblin::{Gnoblin, LogLevel};

/// The key that brings a minimised window back.
const RESTORE_KEY: &str = "Super+Shift+H";

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    configure(g, &g.config()?)?;
    let objects = g.objects()?.std()?;
    WindowState::get(&objects)?.start()?;
    FocusPolicy::get(&objects)?.start()?;
    g.on_config(|g, block| {
        if let Err(error) = configure(g, block) {
            g.host().log_at(LogLevel::Warn, &format!("window-state: {error}"));
        }
    })?;
    exports::start(g)?;

    g.input()?.primary()?.bind_with(
        RESTORE_KEY,
        Some(|g: &Gnoblin, _event| {
            let minimised = g
                .host()
                .windows()?
                .into_iter()
                .rev()
                .find(|window| window.is_minimised().unwrap_or(false));
            if let Some(window) = minimised
                && let Some(client) = g.clients()?.get_by_id(&window.id().0.to_string())?
            {
                // std plays the restore motion; a plain write of `minimised` shows the window at once.
                WindowState::get(&g.objects()?.std()?)?.unminimise(&client)?;
                window.focus()?;
            }
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}

/// Gives std the settings `block` says; each mistake is logged with its place.
fn configure(g: &Gnoblin, block: &Block) -> gnoblin::Result<()> {
    let (settings, problems) = settings::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    let objects = g.objects()?.std()?;
    FocusPolicy::get(&objects)?.set_settings(&settings.focus)?;
    let state = WindowState::get(&objects)?;
    state.set_edge_tiling(settings.edge_tiling)?;
    state.set_maximise_motion(settings.maximize_motion)?;
    if let Err(refused) = state.set_maximise_duration(settings.maximize_duration) {
        // What a duration takes is the library's to say, the same for every caller: the key keeps its default, and the refusal is
        // reported at the key's line.
        if let Ok(Some(node)) = block.get("maximize-duration") {
            g.report_config(&node.problem(format!("`maximize-duration` is refused: {refused}")));
        }
        state.set_maximise_duration(settings::Settings::default().maximize_duration)?;
    }
    state.set_maximise_easing(settings.maximize_easing)?;
    // The minimise and restore motion follows the maximise motion unless the block gives it a duration or a curve of its own.
    let minimise_ms = settings.minimize_duration.unwrap_or(settings.maximize_duration);
    if let Err(refused) = state.set_minimise_duration(minimise_ms) {
        if let Ok(Some(node)) = block.get("minimize-duration") {
            g.report_config(&node.problem(format!("`minimize-duration` is refused: {refused}")));
        }
        state.set_minimise_duration(settings::Settings::default().maximize_duration)?;
    }
    state.set_minimise_easing(settings.minimize_easing.unwrap_or(settings.maximize_easing))?;
    state.set_titlebar_double_click(settings.double_click)?;
    state.set_titlebar_middle_click(settings.middle_click)?;
    state.set_titlebar_right_click(settings.right_click)?;
    Ok(())
}
