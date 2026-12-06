//! Bundled plugin `idle`: the idle timers of the `idle` block of `config.kdl`.
//!
//! - `lock-after SECONDS` locks the session once it has had no input for that long (`session.lock`; the `lock-screen` plugin
//!   draws the lock).
//! - `blank-after SECONDS` switches every monitor off (`output.powered`) once the session has had no input for that long, and
//!   lights the ones it switched off again at the next input.
//!
//! Both are watches of the core's `idle` module, so an idle inhibitor (a video player, a window rule's `idle-inhibit`) holds them
//! off as it holds off a screen blank. With no block, or a block that names neither key, the plugin sets no timer. A saved
//! change reaches `on_config`: the old watches are cancelled and the new ones start counting from the next reading. A mistake
//! is logged with its file and line, and leaves that timer off. Turn the plugin off with `idle false`.

mod settings;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::host::LogLevel;
use gnoblin::{Gnoblin, IdleWatch, Listener, Output};

use settings::Settings;

/// The watches in force and what the blank switched off.
#[derive(Default)]
struct State {
    watches: Vec<IdleWatch>,
    /// The listeners of [`Self::watches`]: a dropped listener stops.
    listeners: Vec<Listener>,
    /// The monitors the blank switched off, to light again at the next input.
    blanked: Vec<Output>,
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let state: Shared = Rc::default();
    configure(g, &state, &g.config()?)?;
    let shared = Rc::clone(&state);
    g.on_config(move |g, block| {
        if let Err(error) = configure(g, &shared, block) {
            g.host().log_at(LogLevel::Warn, &format!("idle: {error}"));
        }
    })?;
    Ok(())
}

/// Replaces the timers with the ones `block` says; each mistake is logged with its place.
fn configure(g: &Gnoblin, state: &Shared, block: &Block) -> gnoblin::Result<()> {
    let (settings, problems) = settings::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    let old = {
        let mut held = state.borrow_mut();
        held.listeners.clear();
        std::mem::take(&mut held.watches)
    };
    for watch in old {
        watch.cancel()?;
    }
    light(g, state);
    let idle = g.idle()?;
    let Settings {
        lock_after,
        blank_after,
    } = settings;
    if let Some(seconds) = lock_after {
        let watch = idle.watch(seconds * 1000.0)?;
        let heard = watch.on_idle(|g, _| lock(g))?;
        let mut held = state.borrow_mut();
        held.listeners.push(heard);
        held.watches.push(watch);
    }
    if let Some(seconds) = blank_after {
        let watch = idle.watch(seconds * 1000.0)?;
        let blanking = Rc::clone(state);
        let blanked = watch.on_idle(move |g, _| blank(g, &blanking))?;
        let lighting = Rc::clone(state);
        let lit = watch.on_resume(move |g, _| light(g, &lighting))?;
        let mut held = state.borrow_mut();
        held.listeners.extend([blanked, lit]);
        held.watches.push(watch);
    }
    g.log(&format!(
        "idle: lock after {}, blank after {}",
        describe(lock_after),
        describe(blank_after)
    ));
    Ok(())
}

/// A timer's length for the log: `300 s`, or `never`.
fn describe(seconds: Option<f64>) -> String {
    seconds.map_or_else(|| "never".to_owned(), |seconds| format!("{seconds} s"))
}

/// Asks the compositor to lock the session. A refusal (a session that is locked already, one that cannot lock) is logged.
fn lock(g: &Gnoblin) {
    if let Err(error) = g.session().and_then(|session| session.lock()) {
        g.host()
            .log_at(LogLevel::Warn, &format!("idle: the session cannot be locked: {error}"));
    }
}

/// Switches every monitor that is on off, and remembers them.
fn blank(g: &Gnoblin, state: &Shared) {
    let outputs = match g.outputs().and_then(|outputs| outputs.to_list()) {
        Ok(outputs) => outputs,
        Err(error) => {
            g.host()
                .log_at(LogLevel::Warn, &format!("idle: the monitors cannot be read: {error}"));
            return;
        }
    };
    for output in outputs {
        match output.set_powered(false) {
            Ok(()) => state.borrow_mut().blanked.push(output),
            Err(error) => g.host().log_at(
                LogLevel::Warn,
                &format!("idle: a monitor cannot be switched off: {error}"),
            ),
        }
    }
}

/// Lights the monitors the blank switched off. A monitor that went away meanwhile is skipped.
fn light(g: &Gnoblin, state: &Shared) {
    let blanked = std::mem::take(&mut state.borrow_mut().blanked);
    for output in blanked {
        if output.alive().unwrap_or(false)
            && let Err(error) = output.set_powered(true)
        {
            g.host().log_at(
                LogLevel::Warn,
                &format!("idle: a monitor cannot be switched on: {error}"),
            );
        }
    }
}
