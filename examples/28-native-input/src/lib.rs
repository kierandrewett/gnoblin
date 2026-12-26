//! Example 28: the input matcher of `libgnoblin-core`.
//!
//! A plugin binds a trigger on the seat's input context. The library claims the chord on the seat, shares one claim between the bindings of
//! one trigger, and runs the right binding when the chord is pressed. This plugin binds:
//!
//! - `Super+a` twice: a binding of priority 5 that declines the press (it answers `false`), and a binding of priority 0 that handles it,
//!   so a press runs the first and then the second;
//! - `Super+b`: a binding that says which generation of the plugin handles it, so a reload that hands the chord to the next generation is
//!   seen: the compositor never holds the chord for nobody and never for both.
//!
//! Every line it logs starts with `input:`. Build it with `cargo build -p gnoblin-example-native-input` and turn it on with a
//! `native-input` block in `config.kdl`; `examples/README.md` shows how.

use gnoblin::{BindingOptions, Gnoblin};

/// Which generation of the plugin this is. A reload test builds the example again with another number.
const GENERATION: u32 = 1;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let model = Gnoblin::get(&objects)?;
    let input = model.input()?;
    let context = input.primary()?;

    // A press runs the binding of the higher priority first. It declines, so the press goes on to the next.
    context.bind_with(
        "Super+a",
        Some(|g: &Gnoblin, _| {
            g.log("input: high declines Super+a");
            Ok(false)
        }),
        Some(&BindingOptions {
            id: Some("high".to_owned()),
            priority: Some(5.0),
            ..BindingOptions::default()
        }),
    )?;
    context.bind_with(
        "Super+a",
        Some(|g: &Gnoblin, _| {
            g.log("input: low handles Super+a");
            Ok(true)
        }),
        Some(&BindingOptions {
            id: Some("low".to_owned()),
            ..BindingOptions::default()
        }),
    )?;

    // The chord the next generation of the plugin is handed.
    context.bind_with(
        "Super+b",
        Some(|g: &Gnoblin, _| {
            g.log(&format!("input: generation {GENERATION} handles Super+b"));
            Ok(true)
        }),
        None,
    )?;

    // Three bindings stand on two claims: the two of `Super+a` share one.
    g.log(&format!(
        "input: generation {GENERATION} holds {} claims for {} bindings",
        context.claims()?.len(),
        context.describe_bindings()?.len()
    ));
    g.log(&format!("input: generation {GENERATION} is running"));
    Ok(())
}
