//! Golden plugin of example 12, on std.
//!
//! Built once against ABI 1.0 of the core and of std, and stored as a binary (see the core-only one for the idea). It logs the
//! versions it was built for and the versions it finds installed, takes one floating workspace per output from std, and logs
//! where std places each client, so a test sees a later `libgnoblin-std` and a later core serve a plugin that was not recompiled.

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{Desks, WorkspacePolicy, WorkspacePolicyMode};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (core_major, core_minor, core_patch) = gnoblin::installed_abi();
    let (std_major, std_minor, std_patch) = gnoblin::stdlib::installed_abi();
    g.log(&format!(
        "golden-std-plugin: built for core ABI {}.{} and std ABI {}.{}; installed core ABI {core_major}.{core_minor}.{core_patch}, installed std ABI {std_major}.{std_minor}.{std_patch}",
        gnoblin::ABI_MAJOR,
        gnoblin::ABI_MINOR,
        gnoblin::stdlib::ABI_MAJOR,
        gnoblin::stdlib::ABI_MINOR
    ));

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
                "golden-std-plugin: client {} is on workspace {workspace}",
                client.id().unwrap_or_default()
            ));
        })?
        .keep();

    g.log("golden-std-plugin: running");
    Ok(())
}
