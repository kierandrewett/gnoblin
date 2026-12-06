//! A plugin's own block of `config.kdl` (`config_block`), and the callbacks that hear it changed (`on_config`).
//!
//! The plugin host reads the session's configuration and gives each plugin's block to [`set_block`] before the plugin starts and
//! after every reload: the keys of the plugin's section that are not the host's, with the place each is written at, in the records
//! `gnoblin_kdl::plugins` describes. A generation reads the block of its plugin, so a staged generation (a reload) reads the same
//! block as the one it replaces.
//!
//! When a reload changes a plugin's keys, the host calls [`changed`]: every `on_config` callback of the plugin's serving generation
//! runs, on the plugin host thread, under the callback budget. A plugin with none is reloaded instead, by the caller, so its entry
//! function reads the new block.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use gnoblin_core_abi::{GnoblinCtx, GnoblinDropFn, GnoblinReg, GnoblinShutdownFn};
use gnoblin_plugin_host::generation::{CallbackOutcome, GenerationState, PluginId};
use gnoblin_plugin_host::handle::{KIND_REG, encode};

use crate::budget;
use crate::registry::{self, HOST, Subscription};

/// One `on_config` registration.
struct Hook {
    /// Which registration it is: the key its cleanup removes.
    key: u64,
    plugin: PluginId,
    generation: u64,
    cb: GnoblinShutdownFn,
    user: usize,
}

#[derive(Default)]
struct Table {
    /// Each plugin's block, as the host applied it last.
    blocks: HashMap<PluginId, String>,
    hooks: Vec<Hook>,
    next_key: u64,
}

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(Mutex::default);

fn table() -> MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets the block `plugin` reads from now on. Plugin host thread.
pub(crate) fn set_block(plugin: PluginId, block: &str) {
    table().blocks.insert(plugin, block.to_owned());
}

/// `config_block`: the block of the plugin of the generation `ctx`, empty when it has none.
pub(crate) fn block(ctx: GnoblinCtx) -> Result<String, i32> {
    let generation = registry::check_ctx(ctx, "config_block", true)?;
    let Some(plugin) = registry::plugin_of(generation) else {
        return Ok(String::new());
    };
    Ok(table().blocks.get(&plugin).cloned().unwrap_or_default())
}

/// `on_config`: adopts `user`, returning the registration, or zero (with `user` not adopted and the last error set).
pub(crate) fn register(
    ctx: GnoblinCtx,
    cb: GnoblinShutdownFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    const WHAT: &str = "on_config";
    let Ok(generation) = registry::check_ctx(ctx, WHAT, true) else {
        return 0;
    };
    let plugin = registry::plugin_of(generation).unwrap_or(0);
    let key = {
        let mut table = table();
        table.next_key += 1;
        table.next_key
    };
    let subscription = Subscription {
        // The hook is run by `changed`, not by an event: the registration is for its lifetime and its cleanup.
        matches: Box::new(|_| false),
        call: Arc::new(|_| CallbackOutcome::Handled),
        cleanup: Some(Box::new(move || table().hooks.retain(|hook| hook.key != key))),
    };
    let Ok(id) = registry::subscribe(ctx, WHAT, subscription, user, drop_user) else {
        return 0;
    };
    table().hooks.push(Hook {
        key,
        plugin,
        generation,
        cb,
        user: user as usize,
    });
    encode(KIND_REG, id)
}

/// The keys of `plugin` changed: runs every `on_config` callback of its serving generation, in the order they were registered.
/// False when it has none, and the caller reloads the plugin instead. Plugin host thread, between dispatches.
pub(crate) fn changed(plugin: PluginId) -> bool {
    let hooks: Vec<(u64, GnoblinShutdownFn, usize)> = table()
        .hooks
        .iter()
        .filter(|hook| hook.plugin == plugin && HOST.state_of(hook.generation) == Some(GenerationState::Active))
        .map(|hook| (hook.generation, hook.cb, hook.user))
        .collect();
    let label: Arc<str> = Arc::from("on_config");
    for (generation, cb, user) in &hooks {
        let _watch = budget::watch(*generation, &label);
        // SAFETY: `cb` and `user` came from one `on_config` of a generation that serves on this thread, the plugin host thread;
        // the registration, and so `user`, lives until its cleanup, which cannot run during this call.
        unsafe { cb(*user as *mut c_void) };
    }
    !hooks.is_empty()
}

/// The plugin host ends: no block is kept for the next session.
pub(crate) fn reset() {
    table().blocks.clear();
}

#[cfg(test)]
mod tests {
    use core::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gnoblin_plugin_host::generation::GenerationInfo;
    use gnoblin_plugin_host::handle::{KIND_CTX, encode};

    use super::{HOST, block, changed, register, set_block};

    fn open(plugin: u64, name: &str) -> gnoblin_core_abi::GnoblinCtx {
        let id = HOST.new_generation(GenerationInfo {
            plugin,
            plugin_name: name.to_owned(),
            ..GenerationInfo::default()
        });
        let ctx = encode(KIND_CTX, id);
        crate::registry::activate(ctx).expect("the generation activates");
        ctx
    }

    static RAN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn count(_user: *mut c_void) {
        RAN.fetch_add(1, Ordering::Relaxed);
    }

    #[test]
    fn a_generation_reads_its_plugins_block_and_hears_it_changed_until_it_retires() {
        let ctx = open(930, "clock");
        assert_eq!(block(ctx).as_deref(), Ok(""), "no block was set");
        set_block(930, "N\t0\tformat\t\t0\n");
        assert_eq!(block(ctx).as_deref(), Ok("N\t0\tformat\t\t0\n"));

        assert!(!changed(930), "with no callback the plugin is reloaded instead");
        assert_ne!(register(ctx, count, core::ptr::null_mut(), None), 0);
        let before = RAN.load(Ordering::Relaxed);
        assert!(changed(930));
        assert_eq!(RAN.load(Ordering::Relaxed), before + 1);
        assert!(!changed(931), "another plugin's change runs none of them");

        crate::host::close_generation(ctx);
        assert!(!changed(930), "a retired generation hears nothing");
        assert_eq!(
            register(ctx, count, core::ptr::null_mut(), None),
            0,
            "a retired generation registers nothing"
        );
    }
}
