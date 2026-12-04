//! Bundled plugin `alerts`: std's `NotRespondingAlerts`, the alert over a window that stopped answering, with Wait and Force
//! quit.
//!
//! Turn it off with `alerts false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::std::NotRespondingAlerts;
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    NotRespondingAlerts::get(&g.objects()?.std()?)?.start()?;
    Ok(())
}
