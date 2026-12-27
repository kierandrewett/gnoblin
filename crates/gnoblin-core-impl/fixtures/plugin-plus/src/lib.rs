//! A plugin that claims `Super+Return` in the plus form and starts a terminal on it.
//!
//! The SDK passes the chord to the compositor as it is written, so the session this plugin runs in proves the compositor's chord
//! parser reads the plus form: if it did not, the claim would be refused and the terminal would never start. The test
//! (`crates/gnoblin-bin/tests/native_plugin_spelling.rs`) types the chord on a virtual keyboard.

use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(root: &Gnoblin) -> gnoblin::Result<(), gnoblin::CoreError> {
    let g = root.host();
    g.bind("Super+Return", |g| {
        if let Err(error) = g.spawn("foot") {
            g.log(&format!("cannot start a terminal: {error}"));
        }
    })?;
    g.log("plugin-plus claimed Super+Return");
    Ok(())
}
