//! `gnoblinctl plugin list` and `gnoblinctl plugin call`: the session's plugins, and the functions they export.
//!
//! `config.kdl` is the only control: a plugin is switched on or off, or pointed at another file, by editing its block, and the
//! session applies the edit live. `list` reads what the plugin host last wrote (`plugin.list`): each plugin in load order with
//! its state, where its file came from, its running generation and its last error, then, indented, the host's account of its
//! generation chain (reloads committed and failed, retired libraries kept mapped, the last reload and the last failed build)
//! and the names it exports. `call` runs one of those exports (`plugin.call`) and prints what it answered.

use std::io::Write;

use gnoblin_client::wire::PluginRow;
use gnoblin_client::{Client, Transport};

use crate::commands::Failure;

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

/// One plugin as the text output shows it: `NAME  STATE  SOURCE  PATH  generation N  ERROR`, the empty parts left out.
fn line(row: &PluginRow, width: usize) -> String {
    let mut text = format!("{:<width$}  {:<8}", row.name, row.state);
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
            ..PluginRow::default()
        };
        assert_eq!(
            line(&running, 11),
            "window-menu  running   bundled    /usr/lib64/gnoblin/plugins/libwindow_menu.so  generation 2"
        );
        let off = PluginRow {
            name: "launcher".to_owned(),
            state: "disabled".to_owned(),
            ..PluginRow::default()
        };
        assert_eq!(line(&off, 11), "launcher     disabled");
    }
}
