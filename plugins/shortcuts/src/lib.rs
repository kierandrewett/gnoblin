//! Bundled plugin `shortcuts`: the key chords of its block in `config.kdl`, each running a command or calling a function another
//! plugin exports.
//!
//! ```kdl
//! shortcuts {
//!     terminal binding="Super+Return" command="foot"
//!     brighter binding="XF86MonBrightnessUp" command="brightnessctl set 5%+"
//!     volume-up {
//!         binding "XF86AudioRaiseVolume"
//!         call "osd::show" "Volume" "5"
//!         trigger "release"
//!     }
//! }
//! ```
//!
//! Each child of the block is one shortcut, by a name of 1 to 64 letters, digits, `_` and `-` (or `shortcut "NAME"`). Each key
//! of a shortcut is a property of its node (`binding="Super+Return"`) or a child (`binding "Super+Return"`), and the two forms
//! may be mixed; a key written twice is a mistake.
//!
//! - `binding`: the key chord, in either spelling (`<Super>Return` or `Super+Return`). Required.
//! - `command`: the program and its arguments, run directly. As a property it is one string split into words by the shell's
//!   rules (quotes keep spaces, no shell runs); as a child each string is one argument as written. `call`: an export's name and
//!   its arguments, each read as a bare value is (`true`, `false`, a number, or text). A shortcut has one of the two.
//! - `trigger`: `press` (the default) or `release`, the key edge that runs it.
//! - `enable false` keeps the shortcut in the file but binds nothing.
//!
//! A shortcut with a mistake is logged with its file and line and left out; the others are bound. The plugin has no `on_config`
//! callback, so a save of the block reloads it, and the new generation binds the shortcuts the block has then. Turn every
//! shortcut off with `shortcuts false`.

use gnoblin::Gnoblin;
use gnoblin::Val;
use gnoblin::config::{Node, Problem};
use gnoblin::host::{ChordState, Host, LogLevel};

/// The keys of one shortcut.
const KEYS: &[&str] = &["binding", "command", "call", "trigger", "enable"];

/// What a shortcut does when its chord fires.
enum Action {
    /// Runs the program and its arguments.
    Command(Vec<String>),
    /// Calls the export with the arguments.
    Call(String, Vec<Val>),
}

/// One shortcut, read.
struct Shortcut {
    binding: String,
    release: bool,
    action: Action,
}

/// Whether `name` can name a shortcut: 1 to 64 letters, digits, `_` and `-`.
fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
}

/// Reads one argument of `call` as `config.kdl` reads a bare value: `true` and `false` are booleans, a whole number is an
/// integer, a number with a fraction is a double, and anything else is text.
fn bare(text: &str) -> Val {
    match text {
        "true" => return Val::Bool(true),
        "false" => return Val::Bool(false),
        _ => {}
    }
    if let Ok(number) = text.parse::<i64>() {
        return Val::Int(number);
    }
    match text.parse::<f64>() {
        Ok(number) if number.is_finite() && text.contains(['.', 'e', 'E']) => Val::Double(number),
        _ => Val::Text(text.to_owned()),
    }
}

/// The name of the shortcut `node`: its own name, or the key of `shortcut "NAME" { … }`.
fn name_of(node: &Node) -> String {
    match (node.name(), node.args()) {
        ("shortcut", [key]) => key.as_str().map_or_else(|| node.name().to_owned(), str::to_owned),
        (name, _) => name.to_owned(),
    }
}

/// Keeps the value of `found`, or puts its problem in `problems`.
fn take<T>(found: Result<Option<T>, Problem>, problems: &mut Vec<Problem>) -> Option<T> {
    found.unwrap_or_else(|problem| {
        problems.push(problem);
        None
    })
}

/// Reads the shortcut `node`. `Ok(None)` for one that says `enable false`.
fn read(node: &Node, name: &str) -> Result<Option<Shortcut>, Vec<Problem>> {
    let mut problems = node.unknown_keys(KEYS);
    if !valid_name(name) {
        problems.push(node.problem(format!(
            "`{name}` is not a shortcut name: use 1 to 64 letters, digits, `_` and `-`"
        )));
    }
    let keyed = node.name() == "shortcut" && node.args().len() == 1;
    if !keyed && !node.args().is_empty() {
        problems.push(node.problem(format!(
            "the shortcut `{name}` takes its keys as properties or children, as in `{name} binding=\"Super+Return\" command=\"foot\"`"
        )));
    }
    let enabled = take(node.key("enable").map(|key| key.map(|key| key.bool())), &mut problems)
        .map(|enabled| {
            enabled.unwrap_or_else(|problem| {
                problems.push(problem);
                true
            })
        })
        .unwrap_or(true);
    let binding = match take(node.key("binding"), &mut problems) {
        Some(key) => match key.string() {
            Ok(binding) if !binding.is_empty() => Some(binding),
            Ok(_) => {
                problems.push(key.problem("`binding` is a key chord such as Super+Return, not an empty string"));
                None
            }
            Err(problem) => {
                problems.push(problem);
                None
            }
        },
        None => {
            problems.push(node.problem(format!(
                "the shortcut `{name}` has no `binding`: add one, a key chord such as Super+Return"
            )));
            None
        }
    };
    let release = match take(node.key("trigger"), &mut problems).map(|key| (key.string(), key)) {
        None => false,
        Some((Ok(trigger), key)) => match trigger.as_str() {
            "press" => false,
            "release" => true,
            other => {
                problems.push(key.problem(format!("`trigger` is press or release, not {other:?}")));
                false
            }
        },
        Some((Err(problem), _)) => {
            problems.push(problem);
            false
        }
    };
    let mut words = |key: &str| {
        take(node.key(key), &mut problems).map(|found| match found.words() {
            Ok(words) if !words[0].is_empty() => Ok(words),
            Ok(_) => Err(found.problem(format!("the first word of `{key}` names what to run, and is empty"))),
            Err(problem) => Err(problem),
        })
    };
    let (command, call) = (words("command"), words("call"));
    let action = match (command, call) {
        (Some(Ok(argv)), None) => Some(Action::Command(argv)),
        (None, Some(Ok(call))) => Some(Action::Call(
            call[0].clone(),
            call[1..].iter().map(|word| bare(word)).collect(),
        )),
        (Some(Err(problem)), _) | (_, Some(Err(problem))) => {
            problems.push(problem);
            None
        }
        (Some(Ok(_)), Some(Ok(_))) => {
            problems.push(node.problem(format!(
                "the shortcut `{name}` has a `command` and a `call`: keep one of them"
            )));
            None
        }
        (None, None) => {
            problems.push(node.problem(format!(
                "the shortcut `{name}` runs nothing: add a `command` or a `call`"
            )));
            None
        }
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    if !enabled {
        return Ok(None);
    }
    Ok(binding.zip(action).map(|(binding, action)| Shortcut {
        binding,
        release,
        action,
    }))
}

/// Runs what the shortcut `name` does.
fn run(h: &Host, name: &str, action: &Action) {
    match action {
        Action::Command(argv) => {
            if let Err(error) = h.spawn_with(&argv[0], &argv[1..]) {
                h.log_at(
                    LogLevel::Warn,
                    &format!("the shortcut {name}'s command did not start: {error}"),
                );
            }
        }
        Action::Call(export, args) => {
            if let Err(error) = h.call_export(export, args) {
                h.log_at(
                    LogLevel::Warn,
                    &format!("the shortcut {name}'s call of {export} failed: {error}"),
                );
            }
        }
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let h = g.host();
    let block = g.config()?;
    let mut bound = 0;
    let mut names: Vec<String> = Vec::new();
    for node in block.nodes() {
        let name = name_of(node);
        if names.contains(&name) {
            g.report_config(&node.problem(format!(
                "the shortcut `{name}` is written twice; the first one is bound"
            )));
            continue;
        }
        names.push(name.clone());
        let Shortcut {
            binding,
            release,
            action,
        } = match read(node, &name) {
            Ok(Some(shortcut)) => shortcut,
            Ok(None) => continue,
            Err(problems) => {
                for problem in &problems {
                    g.report_config(problem);
                }
                continue;
            }
        };
        let wanted = if release {
            ChordState::Release
        } else {
            ChordState::Press
        };
        let fires = name.clone();
        match h.bind_events(&binding, move |h, event| {
            if event.state == wanted {
                run(h, &fires, &action);
            }
        }) {
            Ok(_) => bound += 1,
            Err(error) => {
                g.report_config(&node.problem(format!("the shortcut `{name}` cannot bind {binding:?}: {error}")))
            }
        }
    }
    g.log(&format!("shortcuts: {bound} bound"));
    Ok(())
}
