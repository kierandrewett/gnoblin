//! Example 44: a key remapper, an input filter that runs on the compositor thread.
//!
//! An input filter sees every key before the compositor routes it: before the shortcuts, the claims of other plugins, the lock screen
//! and the clients. This plugin rewrites the key code of the keys in its table, so every reader of the key (a client, a shortcut, a
//! plugin's chord) sees the remapped key. It starts with `CapsLock` as `Escape`, and its export `key-remap::map FROM TO` (evdev key
//! codes, `TO` 0 to clear) changes the table while it runs, for example from a `call` shortcut in `config.kdl` or with
//! `gnoblinctl plugin call key-remap::map 58 29` (`CapsLock` as `Control`).
//!
//! A key is released as the key it was pressed as, so a table changed while a key is held never leaves a key stuck down.
//!
//! The filter runs inside the compositor's input path: it only reads two small tables under a lock the export holds for a moment.
//! Every line it logs starts with `remap:`. Build it with `cargo build -p gnoblin-example-native-key-remap` and enable it with
//! `native-key-remap { watch true }`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin::hooks::{InputKind, Verdict};
use gnoblin::{Gnoblin, Val};

/// `KEY_CAPSLOCK` and `KEY_ESC` of `linux/input-event-codes.h`.
const CAPSLOCK: u32 = 58;
const ESCAPE: u32 = 1;

/// The table, and the keys held now with the code each was pressed as.
#[derive(Default)]
struct Remap {
    table: HashMap<u32, u32>,
    held: HashMap<(u64, u32), u32>,
}

/// A key code an export argument names.
fn code(value: &Val) -> gnoblin::Res<u32> {
    match value {
        Val::Int(code) => {
            u32::try_from(*code).map_err(|_| gnoblin::Fail::type_error(format!("{code} is not a key code")))
        }
        other => Err(gnoblin::Fail::type_error(format!("{other:?} is not a key code"))),
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let remap = Arc::new(Mutex::new(Remap::default()));
    remap
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .table
        .insert(CAPSLOCK, ESCAPE);

    // The filter: priority 0, so a filter of a lower number (one that drops keys, say) runs before it.
    let filter = Arc::clone(&remap);
    g.host().input_filter(0, move |event, _inject| {
        if event.kind != InputKind::Key {
            return Verdict::Pass;
        }
        let mut remap = filter.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (event.device, event.code);
        let to = if event.pressed() {
            let to = remap.table.get(&event.code).copied().unwrap_or(event.code);
            remap.held.insert(key, to);
            to
        } else {
            remap.held.remove(&key).unwrap_or(event.code)
        };
        event.code = to;
        Verdict::Pass
    })?;

    let table = Arc::clone(&remap);
    g.host().export("key-remap::map", move |args| {
        let [from, to] = args else {
            return Err(gnoblin::Fail::type_error(
                "key-remap::map takes two key codes: FROM TO (TO 0 clears FROM)",
            ));
        };
        let (from, to) = (code(from)?, code(to)?);
        let mut remap = table.lock().unwrap_or_else(PoisonError::into_inner);
        if to == 0 {
            remap.table.remove(&from);
        } else {
            remap.table.insert(from, to);
        }
        Ok(Val::Int(i64::from(to)))
    })?;

    g.log(&format!(
        "remap: running, CapsLock ({CAPSLOCK}) types Escape ({ESCAPE})"
    ));
    Ok(())
}
