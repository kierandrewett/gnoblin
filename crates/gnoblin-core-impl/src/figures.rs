//! What the plugin thread tells the session about itself: the figures of the IPC's `plugin_host` object.
//!
//! The thread keeps no figure of its own. The callback budget already files every callback and `init` it runs
//! ([`crate::budget`]), and [`read`] turns that account into the longest turn of the last second, its plugin, and every
//! plugin's strikes. This module is the rest: when a reader looks, and how it learns there is something new to read.
//!
//! The IPC dispatcher reads the figures; the plugin thread never pushes them. A thread that has nothing to do must cost the
//! session nothing, so the dispatcher is woken once when the thread goes from idle to busy ([`turn_changed`]), reads, and is
//! told by the figures themselves when to read again ([`PluginFigures::read_again`]): a quarter second while a turn ran in the last
//! second or one is still running, a second while a strike is inside its window, never otherwise. Between two readings a
//! turn costs one atomic load.
//!
//! # Failure modes
//!
//! 1. **A turn that starts while the reader has gone quiet is never read:** the reader says "never" only after it has set
//!    [`ARMED`] to false and read the account once more, and a turn files itself before it looks at the flag, so a turn
//!    either shows in that reading or finds the flag down and wakes the reader.
//! 2. **A callback that never returns publishes nothing:** it is a turn that is still running: the reader reads again a
//!    quarter second after the last reading, and counts it for as long as it has run.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gnoblin_compositor::inproc_plugin::PluginFigures;

/// How long after a reading the next one is owed while the thread is busy.
const BUSY_READ: Duration = Duration::from_millis(250);

/// How long after a reading the next one is owed while a strike is inside its window and the thread is not busy.
const STRIKE_READ: Duration = Duration::from_secs(1);

/// What wakes the reader: the IPC dispatcher's, set once by [`watch`].
type Wake = Arc<dyn Fn() + Send + Sync>;

static WAKE: Mutex<Option<Wake>> = Mutex::new(None);

/// Whether a reader is already owed a reading: set when it is woken, and while it reads again by itself.
static ARMED: AtomicBool = AtomicBool::new(false);

/// How many nodes the map of makers holds before a node made adds a sweep of the ones that are gone.
const MAKERS_SWEEP_AT: usize = 4096;

/// The plugin that made each tree node still in the tree, by the name of its block in `config.kdl`.
///
/// The compositor sees one tree writer, the plugin host, and cannot tell the plugins apart; the host can, because every write
/// names the generation it comes from. It is read from the IPC dispatcher's thread, so it is a table of its own and not part of
/// the plugin thread's session.
static MAKERS: Mutex<Option<HashMap<u64, Arc<str>>>> = Mutex::new(None);

/// A plugin generation made, or took over, the tree node `node`. `alive` says whether another node still is in the tree: when the
/// table has grown it drops the nodes that are gone (the compositor takes a window's nodes with it, and tells no one here).
pub(crate) fn node_made(node: u64, generation: u64, alive: impl Fn(u64) -> bool) {
    let Some(name) = crate::registry::plugin_of_generation(generation) else {
        return;
    };
    let mut guard = MAKERS.lock().unwrap_or_else(PoisonError::into_inner);
    let makers = guard.get_or_insert_with(HashMap::new);
    if makers.len() >= MAKERS_SWEEP_AT {
        makers.retain(|node, _| alive(*node));
    }
    makers.insert(node, Arc::from(name));
}

/// The nodes `nodes` left the tree.
pub(crate) fn nodes_gone(nodes: &[u64]) {
    if let Some(makers) = MAKERS.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        for node in nodes {
            makers.remove(node);
        }
    }
}

/// The plugin that made `node`.
pub(crate) fn node_owner(node: u64) -> Option<String> {
    let guard = MAKERS.lock().unwrap_or_else(PoisonError::into_inner);
    guard.as_ref()?.get(&node).map(|name| name.to_string())
}

/// Forgets every maker: a new plugin host starts with an empty tree.
pub(crate) fn reset() {
    *MAKERS.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Tells the thread whom to wake when it goes from idle to busy.
pub(crate) fn watch(wake: Wake) {
    *WAKE.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    ARMED.store(false, Ordering::SeqCst);
}

/// A turn began or ended. Wakes the reader when it is not already owed a reading.
pub(crate) fn turn_changed() {
    if ARMED.load(Ordering::Relaxed) || ARMED.swap(true, Ordering::AcqRel) {
        return;
    }
    let wake = WAKE.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(wake) = wake {
        wake();
    }
}

/// Reads the figures. `names` are the plugins in load order, each with the number the budget keeps its account under.
pub(crate) fn read(names: &[(u64, String)]) -> PluginFigures {
    // Down first, then the account: see failure mode 1.
    ARMED.store(false, Ordering::SeqCst);
    let turns = crate::budget::turn_figures();
    let strikes: Vec<(String, u64)> = names
        .iter()
        .map(|(id, name)| (name.clone(), crate::budget::strikes(*id) as u64))
        .collect();
    let (turn_max_ms, turn_max_plugin) = match turns.plugin {
        Some(plugin) => (
            turns.longest.as_secs_f64() * 1000.0,
            names
                .iter()
                .find(|(id, _)| *id == plugin)
                .map(|(_, name)| name.clone())
                .unwrap_or_default(),
        ),
        None => (0.0, String::new()),
    };
    let read_again = if turns.busy {
        Some(BUSY_READ)
    } else if strikes.iter().any(|(_, count)| *count > 0) {
        Some(STRIKE_READ)
    } else {
        None
    };
    if read_again.is_some() {
        ARMED.store(true, Ordering::SeqCst);
    }
    PluginFigures {
        turn_max_ms,
        turn_max_plugin,
        strikes,
        read_again,
    }
}
