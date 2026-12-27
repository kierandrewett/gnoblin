//! Example 49: a plugin that is a program of its own.
//!
//! The source is a plugin like any other: `#[gnoblin::main]`, `g.bind`, `g.clients()`, an export. What differs is the build. This
//! crate is a binary, and its `gnoblin` dependency turns on the `program` feature, so `#[gnoblin::main]` also writes the program's
//! `fn main`. The compositor starts the program from its block of `config.kdl`, serves the plugin API to it over a socket, and
//! starts it again when it ends or when the file changes. A crash of the program is not a crash of the session, and the windows
//! it placed stay connected while it reloads.
//!
//! ```kdl
//! program-rust {
//!     path "/path/to/examples/49-program-rust/target/debug/program-rust"
//!     greeting "hello"
//!     key "<Super>p"
//!     call "program-rust::count"
//! }
//! ```
//!
//! - `greeting` is logged when the plugin starts, with the process it runs as;
//! - `key` (`<Super>p` when it is not set) lines the windows up side by side and counts the presses;
//! - `call` names an export, which the plugin calls after each press and logs the answer of;
//! - the plugin exports `program-rust::count`, the number of presses: `gnoblinctl plugin call program-rust::count`.
//!
//! Every line it logs starts with `program:`. Build it with `cargo build --manifest-path examples/49-program-rust/Cargo.toml`;
//! each build replaces the program, which reloads it.

use std::cell::Cell;

use gnoblin::config::{Block, Node};
use gnoblin::{Gnoblin, Rect, Val};

/// The keys this plugin reads.
const KEYS: &[&str] = &["greeting", "key", "call"];

thread_local! {
    /// How many times the key was pressed. A program has one plugin thread, so a thread-local is the plugin's state.
    static PRESSES: Cell<i64> = const { Cell::new(0) };
}

/// The export: how many times the key was pressed.
#[gnoblin::export("program-rust::count")]
fn count(_g: &Gnoblin, _args: &[Val]) -> gnoblin::Result<Val> {
    Ok(Val::Int(PRESSES.with(Cell::get)))
}

/// Puts every window in a row of 400 by 300 rectangles, in the order they opened, and says how many there were.
fn line_up(g: &Gnoblin) -> gnoblin::Result<usize> {
    let windows = g.clients()?.to_list()?;
    for (index, window) in windows.iter().enumerate() {
        window.set_bounds(&Rect {
            x: 20.0 + 420.0 * index as f64,
            y: 100.0,
            width: 400.0,
            height: 300.0,
        })?;
    }
    Ok(windows.len())
}

/// The setting `name`, written once; a wrong one is reported with its line and left out.
fn setting<'a>(g: &Gnoblin, block: &'a Block, name: &str) -> Option<&'a Node> {
    block.get(name).unwrap_or_else(|problem| {
        g.report_config(&problem);
        None
    })
}

/// The text of the setting `name`.
fn text(g: &Gnoblin, block: &Block, name: &str) -> Option<String> {
    let node = setting(g, block, name)?;
    node.string()
        .map(str::to_owned)
        .inspect_err(|problem| g.report_config(problem))
        .ok()
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let block = g.config()?;
    for problem in block.unknown(KEYS) {
        g.report_config(&problem);
    }
    let greeting = text(g, &block, "greeting").unwrap_or_else(|| "hello".to_owned());
    let key = text(g, &block, "key").unwrap_or_else(|| "<Super>p".to_owned());
    let call =
        setting(g, &block, "call").and_then(|node| node.strings().inspect_err(|problem| g.report_config(problem)).ok());
    g.log(&format!(
        "program: running as process {}: {greeting}",
        std::process::id()
    ));

    g.export(count)?;

    let pressed = key.clone();
    g.bind(&key, move |g| -> gnoblin::Result<()> {
        let presses = PRESSES.with(|presses| {
            presses.set(presses.get() + 1);
            presses.get()
        });
        let lined = line_up(g)?;
        g.log(&format!(
            "program: {pressed} pressed {presses} times, {lined} windows lined up"
        ));
        if let Some((name, args)) = call.as_ref().and_then(|words| words.split_first()) {
            let args: Vec<Val> = args.iter().map(|arg| Val::Text(arg.clone())).collect();
            match g.call_export(name, &args) {
                Ok(answer) => g.log(&format!("program: {name} answered {answer}")),
                Err(error) => g.log(&format!("program: {name} failed: {error}")),
            }
        }
        Ok(())
    })?;
    Ok(())
}
