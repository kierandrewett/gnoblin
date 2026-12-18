//! `gnoblinctl plugin list`, `plugin call`, `plugin check` and `plugin watch`: the session's plugins, the functions they export,
//! the dry run of a plugin file, and the rebuild of a plugin project on every save.
//!
//! `config.kdl` is the only control: a plugin is switched on or off, or pointed at another file, by editing its block, and the
//! session applies the edit live. `list` reads what the plugin host last wrote (`plugin.list`): each plugin in load order with
//! its state, where its file came from, its running generation and its last error, then, indented, the host's account of its
//! generation chain (reloads committed and failed, retired libraries kept mapped, the last reload and the last failed build)
//! and the names it exports. `call` runs one of those exports (`plugin.call`) and prints what it answered. `check` needs no
//! session: it runs the launcher's check role (`gnoblin --role check --check-plugin PATH`), which loads the file over an empty
//! desktop and answers `ok` or the loader's error. `watch` needs no session either: it runs cargo, and the session sees the
//! library change ([`watch`]).

pub(crate) mod watch;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gnoblin_client::wire::PluginRow;
use gnoblin_client::{Client, Transport};

use crate::commands::Failure;

/// The variable that names the `gnoblin` launcher `plugin check` runs, for a build tree whose launcher is not installed.
const LAUNCHER_VARIABLE: &str = "GNOBLIN_LAUNCHER";

/// The launcher `plugin check` runs: `$GNOBLIN_LAUNCHER` when it is set, else the `gnoblin` beside this program (an install puts
/// both in one `bin`), else `gnoblin` on `PATH`.
fn launcher() -> PathBuf {
    if let Some(named) = std::env::var_os(LAUNCHER_VARIABLE).filter(|value| !value.is_empty()) {
        return PathBuf::from(named);
    }
    std::env::current_exe()
        .ok()
        .and_then(|program| program.parent().map(|dir| dir.join("gnoblin")))
        .filter(|beside| beside.is_file())
        .unwrap_or_else(|| PathBuf::from("gnoblin"))
}

/// `plugin check PATH [--json]`: `ok` (or `{"plugin": PATH, "result": "ok"}`) and exit 0 when the plugin starts; the loader's
/// error, as a refusal with exit 1, when it does not.
pub(crate) fn check(path: &Path, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let plugin = std::path::absolute(path).map_err(|error| Failure::Refusal {
        code: "io".to_owned(),
        message: format!("cannot resolve {}: {error}", path.display()),
    })?;
    let launcher = launcher();
    let output = Command::new(&launcher)
        .args(["--role", "check", "--check-plugin"])
        .arg(&plugin)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| Failure::Refusal {
            code: "no-launcher".to_owned(),
            message: format!(
                "cannot run the launcher `{}` ({error}); set {LAUNCHER_VARIABLE} to the `gnoblin` to check with",
                launcher.display()
            ),
        })?;
    // The check role's answer: a first line `ok`, or `error` and then the loader's words.
    let answer = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && answer.lines().next() == Some("ok") {
        let result = if json {
            writeln!(out, "{}", serde_json::json!({"plugin": plugin, "result": "ok"}))
        } else {
            writeln!(out, "ok")
        };
        result.map_err(Failure::Io)?;
        return Ok(0);
    }
    let mut words: Vec<String> = answer
        .lines()
        .skip_while(|line| *line == "error")
        .map(str::to_owned)
        .collect();
    let said = String::from_utf8_lossy(&output.stderr);
    if !said.trim().is_empty() {
        words.push(said.trim().to_owned());
    }
    if words.is_empty() {
        words.push(format!("the check exited with {}", output.status));
    }
    Err(Failure::Refusal {
        code: "check-failed".to_owned(),
        message: format!("{}: {}", plugin.display(), words.join("\n")),
    })
}

/// `plugin list [--json]`.
pub(crate) fn list<T: Transport>(client: &mut Client<T>, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let rows = client.plugin_list().map_err(Failure::Client)?;
    if json {
        let value = serde_json::Value::Array(rows.iter().map(row_json).collect());
        writeln!(out, "{value}").map_err(Failure::Io)?;
        return Ok(0);
    }
    let width = rows.iter().map(|row| row.name.len()).max().unwrap_or(0);
    for row in &rows {
        writeln!(out, "{}", line(row, width)).map_err(Failure::Io)?;
        for fact in row.status.lines() {
            writeln!(out, "    {fact}").map_err(Failure::Io)?;
        }
    }
    Ok(0)
}

/// `plugin call NAME [ARG ...] [--json]`: the export's answer on one line, or `{"name": ..., "answer": ...}`. A name no plugin
/// holds, and an export that fails, exit as a refusal with the reason.
pub(crate) fn call<T: Transport>(
    client: &mut Client<T>,
    name: &str,
    arguments: &[String],
    json: bool,
    out: &mut dyn Write,
) -> Result<u8, Failure> {
    let answer = client.plugin_call(name, arguments).map_err(Failure::Client)?;
    let result = if json {
        writeln!(out, "{}", serde_json::json!({"name": name, "answer": answer}))
    } else {
        writeln!(out, "{answer}")
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// One plugin as the text output shows it: `NAME  STATE  KIND  SOURCE  PATH  generation N  ERROR`, the empty parts left out.
fn line(row: &PluginRow, width: usize) -> String {
    let mut text = format!("{:<width$}  {:<8}", row.name, row.state);
    if !row.kind.is_empty() {
        text.push_str(&format!("  {:<10}", row.kind));
    }
    if !row.source.is_empty() {
        text.push_str(&format!("  {:<9}", row.source));
    }
    if !row.path.is_empty() {
        text.push_str(&format!("  {}", row.path));
    }
    if row.generation != 0 {
        text.push_str(&format!("  generation {}", row.generation));
    }
    if !row.error.is_empty() {
        text.push_str(&format!("  {}", row.error));
    }
    text.trim_end().to_owned()
}

fn row_json(row: &PluginRow) -> serde_json::Value {
    serde_json::json!({
        "name": row.name,
        "state": row.state,
        "kind": row.kind,
        "source": row.source,
        "path": row.path,
        "generation": row.generation,
        "error": row.error,
        "status": row.status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_leaves_out_what_a_plugin_does_not_have() {
        let running = PluginRow {
            name: "window-menu".to_owned(),
            state: "running".to_owned(),
            source: "bundled".to_owned(),
            path: "/usr/lib64/gnoblin/plugins/libwindow_menu.so".to_owned(),
            generation: 2,
            kind: "native".to_owned(),
            ..PluginRow::default()
        };
        assert_eq!(
            line(&running, 11),
            "window-menu  running   native      bundled    /usr/lib64/gnoblin/plugins/libwindow_menu.so  generation 2"
        );
        let program = PluginRow {
            name: "clock".to_owned(),
            state: "crashed".to_owned(),
            source: "installed".to_owned(),
            path: "/usr/share/gnoblin/plugins/clock.py".to_owned(),
            error: "it exited with code 1; starting again in 2 s".to_owned(),
            kind: "python".to_owned(),
            ..PluginRow::default()
        };
        assert_eq!(
            line(&program, 11),
            "clock        crashed   python      installed  /usr/share/gnoblin/plugins/clock.py  it exited with code 1; starting \
             again in 2 s"
        );
        let off = PluginRow {
            name: "launcher".to_owned(),
            state: "disabled".to_owned(),
            ..PluginRow::default()
        };
        assert_eq!(line(&off, 11), "launcher     disabled");
    }
}
