//! Example 45: a hot corner, from a hit test that runs on the compositor thread.
//!
//! A hit test is asked what takes the pointer at a point of the layout, each time the compositor picks: every motion, press and
//! scroll. This plugin answers for the top-left corner of the layout only, a square of `SIZE` logical pixels. There it answers
//! "nothing", so no window under the corner takes the pointer, and the first answer after the pointer came into the corner fires the
//! corner once; leaving it re-arms it. Everywhere else it answers "default" and the compositor's own pick decides.
//!
//! Firing posts the action to the plugin thread, where it runs as any other callback: here it logs, where an overview plugin would
//! show its overview. The hit test itself only compares two numbers and flips an atomic flag, because it runs inside the compositor's
//! pointer path. Every line it logs starts with `hot-corner:`. Build it with `cargo build -p gnoblin-example-native-hot-corner` and
//! enable it with `native-hot-corner { watch true }`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gnoblin::Gnoblin;
use gnoblin::hooks::Hit;

/// The side of the corner, in logical pixels.
const SIZE: f64 = 2.0;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let poster = g.host().poster();
    let inside = Arc::new(AtomicBool::new(false));
    let fired = Arc::new(AtomicU64::new(0));
    g.host().hit_test(0, move |x, y| {
        let in_corner = x < SIZE && y < SIZE;
        // Only the change matters: the compositor asks several times for one motion.
        if inside.swap(in_corner, Ordering::Relaxed) != in_corner && in_corner {
            let count = fired.fetch_add(1, Ordering::Relaxed) + 1;
            // A post fails only once this generation has retired, when the corner has nothing left to do.
            let _ = poster.post(move |g| {
                g.log(&format!(
                    "hot-corner: the pointer entered the top-left corner ({count})"
                ))
            });
        }
        if in_corner { Hit::Nothing } else { Hit::Default }
    })?;
    g.log("hot-corner: running");
    Ok(())
}
