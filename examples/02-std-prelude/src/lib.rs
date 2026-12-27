//! Example 2: a desktop plugin on `gnoblin-std`.
//!
//! What it does, in twenty lines:
//!
//! - one floating workspace for every output (the desk's `per_output` workspace policy), made now for the outputs there are and again for each output
//!   that appears; the library places each window the moment it joins a workspace, so no two windows open on the same spot;
//! - a window that opens joins the workspace of the output that has the pointer (the library's own rule, which this plugin does not
//!   repeat: it only says so in the log);
//! - a window takes the keyboard when it opens and when it is clicked, and a click raises it, with no line here: the library starts its focus
//!   policy when a plugin makes its workspaces (`FocusPolicy::stop` ends it for a plugin with a policy of its own);
//! - `<Super>Return` starts a terminal (`foot`);
//! - `<Super>Right` and `<Super>Left` walk the workspaces on the output that shows the focused window.
//!
//! What it is not: it draws nothing. `readelf -d` shows `libgnoblin-std.so.1` as the only library of ours the plugin names, and
//! `libgnoblin-std.so.1` records `libgnoblin-core.so.1` in its turn, so the process maps the chain plugin, std, core, one of each.
//!
//! Build it with `cargo build -p gnoblin-example-std-prelude` and turn it on with a `std-prelude` block in `config.kdl`;
//! `examples/README.md` shows how.

use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{Desks, WorkspacePolicy, WorkspacePolicyMode};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    Desks::get(&objects)?.set_workspaces(&WorkspacePolicy {
        mode: WorkspacePolicyMode::PerOutput,
        ..WorkspacePolicy::default()
    })?;

    g.clients()?
        .on_added(|g, client, _| {
            let workspace = client
                .workspace()
                .ok()
                .flatten()
                .and_then(|workspace| workspace.id().ok())
                .unwrap_or_else(|| "none".to_owned());
            g.log(&format!(
                "client {} is on workspace {workspace}",
                client.id().unwrap_or_default()
            ));
        })?
        .keep();

    // A callback that fails has its error written to the log, so the terminal's start needs no handling here.
    g.bind("<Super>Return", |g| g.spawn(["foot"]))?;

    for (chord, step) in [("<Super>Right", 1), ("<Super>Left", -1)] {
        g.bind(chord, move |g| -> gnoblin::Result<()> {
            let focused = g.clients()?.focused()?;
            if let Some(workspace) = focused.and_then(|client| client.workspace().ok().flatten()) {
                workspace.walk(step)?;
            }
            Ok(())
        })?;
    }

    g.log("std prelude plugin is running");
    Ok(())
}
