//! Bundled plugin `window-fades`: windows fade in when they open, fade out when they close, and slide to a new place over
//! 200 ms instead of jumping.
//!
//! The fades and the placement tween are the compositor's own motion (`seat.builtin_motion`); how long each takes is the
//! `motion.*` settings, which are instant in the core. This plugin sets them to 200 ms while it runs and back to instant when
//! it stops, so `window-fades false` turns the motion off. Reduced motion still turns every animation off.

use gnoblin::__private::setting_set_uint;
use gnoblin::Gnoblin;
use gnoblin::host::Host;

/// How long a fade and the placement tween take, in milliseconds: the stock look.
const MOTION_MS: u64 = 200;

/// The compositor's motion settings this plugin owns.
const KEYS: [&str; 3] = ["motion.map_fade_ms", "motion.unmap_fade_ms", "motion.retarget_ms"];

/// Sets every motion key to `ms`, and answers the keys the core refused, each with why.
fn set_motion(host: &Host, ms: u64) -> Vec<String> {
    KEYS.iter()
        .filter_map(|key| {
            setting_set_uint(host, key, ms)
                .err()
                .map(|error| format!("{key} ({error})"))
        })
        .collect()
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let refused = set_motion(host, MOTION_MS);
    if !refused.is_empty() {
        return Err(gnoblin::Fail::new(
            gnoblin::__private::abi::E_ERR,
            format!("window-fades: the core refused {}", refused.join(", ")),
        ));
    }
    host.on_shutdown(|host| {
        let refused = set_motion(host, 0);
        if !refused.is_empty() {
            host.log(&format!(
                "window-fades: the core refused {} on stop",
                refused.join(", ")
            ));
        }
    })?;
    g.log(&format!("window-fades: windows fade and slide over {MOTION_MS} ms"));
    Ok(())
}
