//! The `shell` verb: which shell Gnoblin would run.
//!
//! `shell list` asks no session: it runs the same discovery the launcher does and prints every shell it can see (the table
//! `gnoblin --list-shells` prints).

use std::io::Write;

use gnoblin_shell_discovery::{Environment, Request, list_shells};
use serde_json::json;

use crate::commands::Failure;

/// `shell list`: the discovery table, with no session involved.
pub(crate) fn list(json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let listing = list_shells(&discovery_environment(), &Request::Discover);
    let result = if json {
        writeln!(out, "{}", json!({ "shells": listing.render() }))
    } else {
        writeln!(out, "{}", listing.render())
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// The facts discovery reads, with the directory launcher files' `module` keys are relative to found from where this
/// program is installed: `<prefix>/lib/gnoblin/shells`, or `lib64`.
fn discovery_environment() -> Environment {
    let mut environment = Environment::from_env();
    environment.module_dir = std::env::current_exe().ok().and_then(|executable| {
        let prefix = executable.parent()?.parent()?.to_path_buf();
        ["lib", "lib64"]
            .into_iter()
            .map(|lib| prefix.join(lib).join("gnoblin").join("shells"))
            .find(|directory| directory.is_dir())
    });
    environment
}
