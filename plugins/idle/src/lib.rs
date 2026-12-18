//! Bundled plugin `idle`: the idle timers of the `idle` block of `config.kdl`, and when the session locks for the machine's
//! sleep and for logind.
//!
//! - `lock-after SECONDS` locks the session once it has had no input for that long (`session.lock`; the `lock-screen` plugin
//!   draws the lock).
//! - `blank-after SECONDS` switches every monitor off (`output.powered`) once the session has had no input for that long, and
//!   lights the ones it switched off again at the next input.
//! - `lock-before-sleep` (on unless the block says `false`) locks the session before the machine sleeps. The plugin holds a
//!   sleep delay (`session.delay_sleep`) so the sleep waits for it; at `before_sleep` it asks for the lock, and gives the
//!   delay back once the lock is under way (`lock_state_changed` leaves `unlocked`), the lock was refused, or the session was
//!   locked already. The lock that is going up then holds the sleep by itself until every output shows the cover, and logind's
//!   delay bounds the whole wait. At `after_sleep` it takes a new delay for the next sleep. Off, it holds no delay, so the
//!   machine sleeps without waiting.
//! - `lock-on-request` (on unless the block says `false`) locks the session when logind asks (`loginctl lock-session`,
//!   `lock_requested`). logind's unlock request is not acted on: only the lock screen's password check unlocks.
//!
//! The timers are watches of the core's `idle` module, so an idle inhibitor (a video player, a window rule's `idle-inhibit`)
//! holds them off as it holds off a screen blank. With no block, or a block that names neither timer, the plugin sets no
//! timer. A saved change reaches `on_config`: the old watches are cancelled and the new ones start counting from the next
//! reading. A mistake is logged with its file and line, and leaves that timer off, or that switch on. Turn the plugin off with
//! `idle false`: then nothing locks before sleep or on logind's request.
//!
//! It exports `idle::toggle`, which a `call` shortcut binds to a key: the first call holds the session awake (an idle inhibitor
//! named `idle::toggle`, so neither timer runs out and no client hears the session go idle), the next lets it idle again. The
//! hold ends with the plugin's generation.

mod settings;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::host::LogLevel;
use gnoblin::{Fail, Gnoblin, IdleInhibitor, IdleWatch, Listener, LockState, Output, SleepDelay, Val};

use settings::Settings;

/// The name of the hold `idle::toggle` takes.
const HOLDER: &str = "idle::toggle";

/// What the sleep delay says the machine waits for.
const SLEEP_REASON: &str = "idle: lock the session before sleep";

thread_local! {
    /// The hold `idle::toggle` took, while it stands.
    static HELD: RefCell<Option<IdleInhibitor>> = const { RefCell::new(None) };
}

/// The watches in force, what the blank switched off, and the sleep's lock.
#[derive(Default)]
struct State {
    watches: Vec<IdleWatch>,
    /// The listeners of [`Self::watches`]: a dropped listener stops.
    listeners: Vec<Listener>,
    /// The monitors the blank switched off, to light again at the next input.
    blanked: Vec<Output>,
    /// `lock-before-sleep` and `lock-on-request`, as the block last said.
    lock_before_sleep: bool,
    lock_on_request: bool,
    /// The sleep delay, held while `lock-before-sleep` is on until a sleep's lock is under way.
    delay: Option<SleepDelay>,
    /// Between `before_sleep` and `after_sleep`.
    sleeping: bool,
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let state: Shared = Rc::default();
    // A hold an earlier generation took ended with it; its handle belongs to that generation's objects and is not dropped here.
    if let Some(stale) = HELD.with(|held| held.borrow_mut().take()) {
        std::mem::forget(stale);
    }
    g.export(toggle)?;
    configure(g, &state, &g.config()?)?;
    let shared = Rc::clone(&state);
    g.on_config(move |g, block| {
        if let Err(error) = configure(g, &shared, block) {
            g.host().log_at(LogLevel::Warn, &format!("idle: {error}"));
        }
    })?;
    let session = g.session()?;
    let sleeping = Rc::clone(&state);
    session.on_before_sleep(move |g, _| before_sleep(g, &sleeping))?.keep();
    let woken = Rc::clone(&state);
    session.on_after_sleep(move |g, _| after_sleep(g, &woken))?.keep();
    let locking = Rc::clone(&state);
    session
        .on_lock_state_changed(move |g, _, lock, _| {
            if lock != LockState::Unlocked && locking.borrow().sleeping {
                release_delay(g, &locking);
            }
        })?
        .keep();
    let asked = Rc::clone(&state);
    session
        .on_lock_requested(move |g, _| {
            if asked.borrow().lock_on_request {
                g.log("idle: logind asked for the lock");
                lock(g);
            }
        })?
        .keep();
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
        lock_before_sleep,
        lock_on_request,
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
    {
        let mut held = state.borrow_mut();
        held.lock_before_sleep = lock_before_sleep;
        held.lock_on_request = lock_on_request;
    }
    hold_sleep(g, state);
    g.log(&format!(
        "idle: lock after {}, blank after {}, lock before sleep {}, lock on request {}",
        describe(lock_after),
        describe(blank_after),
        on_off(lock_before_sleep),
        on_off(lock_on_request)
    ));
    Ok(())
}

/// A switch for the log: `on` or `off`.
fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Holds a sleep delay while `lock-before-sleep` is on and no sleep is under way, and gives it back while it is off.
fn hold_sleep(g: &Gnoblin, state: &Shared) {
    let (wanted, held, sleeping) = {
        let state = state.borrow();
        (state.lock_before_sleep, state.delay.is_some(), state.sleeping)
    };
    if !wanted {
        release_delay(g, state);
    } else if !held && !sleeping {
        match g.session().and_then(|session| session.delay_sleep(SLEEP_REASON)) {
            Ok(delay) => state.borrow_mut().delay = Some(delay),
            Err(error) => g.host().log_at(
                LogLevel::Warn,
                &format!("idle: the next sleep cannot wait for the lock: {error}"),
            ),
        }
    }
}

/// Gives the sleep delay back, if one is held.
fn release_delay(g: &Gnoblin, state: &Shared) {
    let delay = state.borrow_mut().delay.take();
    if let Some(delay) = delay
        && let Err(error) = delay.release()
    {
        g.host().log_at(
            LogLevel::Warn,
            &format!("idle: the sleep delay cannot be released: {error}"),
        );
    }
}

/// The machine is about to sleep: lock first when `lock-before-sleep` is on. The delay goes back once the lock is under way
/// (`lock_state_changed`), when the lock is refused, or at once when the session is locked already.
fn before_sleep(g: &Gnoblin, state: &Shared) {
    state.borrow_mut().sleeping = true;
    if !state.borrow().lock_before_sleep {
        return;
    }
    if covered(g) {
        release_delay(g, state);
        return;
    }
    g.log("idle: the machine is about to sleep, so the session locks first");
    let refused = Rc::clone(state);
    let asked = g.session().and_then(|session| session.lock()).and_then(|operation| {
        operation.catch(move |g, error, code| {
            g.host().log_at(
                LogLevel::Warn,
                &format!("idle: the session cannot be locked before sleep: {code}: {error}"),
            );
            release_delay(g, &refused);
            Ok(())
        })
    });
    if let Err(error) = asked {
        g.host().log_at(
            LogLevel::Warn,
            &format!("idle: the session cannot be locked before sleep: {error}"),
        );
        release_delay(g, state);
    }
}

/// The machine woke: take a delay for the next sleep.
fn after_sleep(g: &Gnoblin, state: &Shared) {
    state.borrow_mut().sleeping = false;
    hold_sleep(g, state);
}

/// Whether the session is locked, or a lock is going up or coming down.
fn covered(g: &Gnoblin) -> bool {
    g.session()
        .ok()
        .and_then(|session| session.status().ok().flatten())
        .is_some_and(|status| status.lock_state.is_some_and(|lock| lock != LockState::Unlocked))
}

/// A timer's length for the log: `300 s`, or `never`.
fn describe(seconds: Option<f64>) -> String {
    seconds.map_or_else(|| "never".to_owned(), |seconds| format!("{seconds} s"))
}

#[gnoblin::export("idle::toggle")]
fn toggle(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    if !args.is_empty() {
        return Err(Fail::err(format!(
            "idle::toggle takes no arguments; it was given {}",
            args.len()
        )));
    }
    if let Some(hold) = HELD.with(|held| held.borrow_mut().take()) {
        hold.release()?;
        g.log("idle: the session may idle again (idle::toggle)");
        return Ok(Val::Text("the session may idle again".to_owned()));
    }
    let hold = g.idle()?.inhibit(HOLDER)?;
    HELD.with(|held| *held.borrow_mut() = Some(hold));
    g.log("idle: the session is held awake (idle::toggle)");
    Ok(Val::Text("the session is held awake".to_owned()))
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
