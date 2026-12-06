//! Golden plugin of example 12 that writes an effect list (`crates/gnoblin-core-abi/DESIGN.md`).
//!
//! `GnoblinEffect` is passed as an array, and it grew when the `shader` and `program` kinds were added. This plugin is built against
//! the struct as it was before (104 bytes, nothing after `colour`) and stored as a binary, so running it on a core that has the
//! larger struct shows that the core reads the array at the stride the plugin built it with. It gives each window four effects in
//! one list, so a core that indexed the array by its own struct size would read the second record from the middle of the first: it
//! writes the list, and it says what the compositor made of it. A software session draws shadows and borders, so the window's
//! read-only `skipped` list stays empty.
//!
//! The effect list is written through the host layer (`Node::set_effects`), the one path that hands the core the raw array.

use gnoblin::Gnoblin;
use gnoblin::host::{Effect, EffectKind, Value, Window};

/// The list every window gets: a shadow, a border, a second shadow and a second border, each with values that only that record
/// carries, so a record read from the wrong place is refused or changes the answer.
fn chain() -> Vec<Effect> {
    let mut shadow = Effect::new(EffectKind::Shadow);
    shadow.offset_x = 3.0;
    shadow.offset_y = 5.0;
    shadow.blur_radius = 9.0;
    shadow.spread = 2.0;
    shadow.colour = "#112233cc".to_owned();
    let mut border = Effect::new(EffectKind::Border);
    border.width = 2.5;
    border.offset = 1.0;
    border.inset = true;
    border.colour = "#ff8800".to_owned();
    let mut inner = Effect::new(EffectKind::Shadow);
    inner.inset = true;
    inner.blur_radius = 4.0;
    inner.colour = "#44556677".to_owned();
    let mut outline = Effect::new(EffectKind::Border);
    outline.width = 1.0;
    outline.colour = "#00aaff".to_owned();
    vec![shadow, border, inner, outline]
}

#[gnoblin::main]
fn main(root: &Gnoblin) -> gnoblin::Result<()> {
    let g = root.host();
    let (major, minor, patch) = gnoblin::installed_abi();
    g.log(&format!(
        "golden-effects-plugin: built for ABI {}.{}; installed core ABI {major}.{minor}.{patch}",
        gnoblin::ABI_MAJOR,
        gnoblin::ABI_MINOR
    ));

    g.on_window_property_changed("skipped", |g, window: &Window, value: &Value| {
        if let Value::Texts(list) = value {
            g.log(&format!(
                "golden-effects-plugin: skipped on window {}: [{}]",
                window.id().0,
                list.join("; ")
            ));
        }
    })?;

    let dress = |g: &gnoblin::host::Host, window: &Window| match window.set_effects(&chain()) {
        Ok(()) => g.log(&format!(
            "golden-effects-plugin: wrote 4 effects on window {}",
            window.id().0
        )),
        Err(error) => g.log(&format!(
            "golden-effects-plugin: cannot write effects on window {}: {error}",
            window.id().0
        )),
    };
    for window in g.windows()? {
        dress(g, &window);
    }
    g.on_client_created(dress)?;

    g.log("golden-effects-plugin: running");
    Ok(())
}
