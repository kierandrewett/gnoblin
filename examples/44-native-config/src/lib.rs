//! Example 44: a plugin's own settings.
//!
//! The plugin reads its block of `config.kdl`:
//!
//! ```kdl
//! native-config {
//!     greeting "hello"
//!     count 3
//!     call "fault::echo" "hi" "5"
//! }
//! ```
//!
//! - `greeting` (a string) and `count` (a whole number) are logged with the place they are written at, and the greeting is
//!   emitted as the event `native-config::greeting` for any plugin that listens (`g.on_event`);
//! - `call` names another plugin's export and its arguments, each read as a bare value is (`"5"` is the number 5), and the plugin
//!   calls it and logs the answer;
//! - a key it does not know, or a value of the wrong kind, is logged as a warning with its file and line, and the rest is used.
//!
//! An edit of the block while the session runs reaches the plugin's `on_config` callback, which reads the block again: the plugin
//! is not reloaded. Every line it logs starts with `config:`. Build it with `cargo build -p gnoblin-example-native-config` and
//! turn it on with a `native-config { ... }` block (`path` to the build, or the library linked into the plugins folder).

use gnoblin::config::{Block, Node};
use gnoblin::{Gnoblin, Val};

/// The keys this plugin reads.
const KEYS: &[&str] = &["greeting", "count", "call"];

/// Reads one argument of `call` as `config.kdl` reads a bare value: `true`, `false`, a whole number, a number, else text.
fn bare(text: &str) -> Val {
    match text {
        "true" => Val::Bool(true),
        "false" => Val::Bool(false),
        _ => text
            .parse::<i64>()
            .map(Val::Int)
            .or_else(|_| text.parse::<f64>().map(Val::Double))
            .unwrap_or_else(|_| Val::Text(text.to_owned())),
    }
}

/// Uses what the block says, and reports what is wrong with it.
fn apply(g: &Gnoblin, block: &Block) {
    for problem in block.unknown(KEYS) {
        g.report_config(&problem);
    }
    if let Some(node) = setting(g, block, "greeting") {
        match node.string() {
            Ok(greeting) => {
                g.log(&format!("config: greeting = {greeting} at {}", node.place()));
                if let Err(error) = g.emit_event("native-config::greeting", &[Val::Text(greeting.to_owned())]) {
                    g.log(&format!("config: the greeting was not emitted: {error}"));
                }
            }
            Err(problem) => g.report_config(&problem),
        }
    }
    if let Some(node) = setting(g, block, "count") {
        match node.int() {
            Ok(count) => g.log(&format!("config: count = {count} at {}", node.place())),
            Err(problem) => g.report_config(&problem),
        }
    }
    if let Some(node) = setting(g, block, "call") {
        match node.strings() {
            Ok(words) => {
                let args: Vec<Val> = words[1..].iter().map(|word| bare(word)).collect();
                match g.call_export(&words[0], &args) {
                    Ok(answer) => g.log(&format!("config: {} answered {answer}", words[0])),
                    Err(error) => g.log(&format!("config: {} failed: {error}", words[0])),
                }
            }
            Err(problem) => g.report_config(&problem),
        }
    }
}

/// The setting `name`, written once; written twice it is reported with both lines and left out.
fn setting<'a>(g: &Gnoblin, block: &'a Block, name: &str) -> Option<&'a Node> {
    block.get(name).unwrap_or_else(|problem| {
        g.report_config(&problem);
        None
    })
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let block = g.config()?;
    g.log(&format!("config: {} keys", block.nodes().len()));
    apply(g, &block);
    g.on_config(|g, block| {
        g.log("config: the block changed");
        apply(g, block);
    })?;
    Ok(())
}
