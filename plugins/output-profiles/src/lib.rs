//! Bundled plugin `output-profiles`: the named profiles of the `output-profiles` block of `config.kdl`, as kanshi has them.
//!
//! A profile is a set of monitors, each named by its connector (`output "eDP-1"`) or by what the monitor reports
//! (`output { make "Dell Inc." model "DELL U2720Q" serial "…" }`), with the settings it takes: `mode`, `scale`, `supersample`,
//! `transform`, `position`, `enabled` and `mirror-of`. A profile applies when the connected monitors are exactly its monitors:
//! as many, and each one matched by an entry of its own. The first profile written that applies is the one used.
//!
//! The plugin chooses a profile when it starts, when a monitor is plugged in or out, and when the block is saved, and applies
//! all of its monitors as one `output_transaction`: the layout is checked with every monitor's settings in place, so monitors can
//! trade places, and the compositor drives the ones the profile leaves on before the ones it switches off. If the compositor
//! refuses the arrangement (a mode it cannot drive, a layout with an overlap) every monitor keeps what it had, and the refusal is
//! logged with the profile, its connectors and the compositor's reason. A key an entry leaves out keeps the monitor's value. With
//! no profile for the connected monitors nothing is changed, and the log says so.
//!
//! A mistake in the block is logged with its file and line, and leaves its profile out.

mod config;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::host::LogLevel;
use gnoblin::{Gnoblin, Output, OutputConfig, OutputTransaction, OutputTransform};

use config::{Facts, Profile, Settings};

/// The profiles in force and what was last decided.
#[derive(Default)]
struct State {
    profiles: Vec<Profile>,
    /// The profile chosen last (`None` for none) and the connectors it was chosen for, sorted: the same answer for the same
    /// monitors is not applied again.
    last: Option<(Option<String>, Vec<String>)>,
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::default();
    take(&shared, g, &g.config()?);
    {
        let shared = Rc::clone(&shared);
        g.on_output_connected(move |g, _| logged(g, settle(&shared, g)))?.keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_output_disconnected(move |g, _| logged(g, settle(&shared, g)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            take(&shared, g, block);
            logged(g, settle(&shared, g));
        })?;
    }
    settle(&shared, g)
}

/// Takes in the profiles of `block`; each mistake is reported with its place, and the profiles read are logged. The next
/// [`settle`] applies the chosen profile again even for the same monitors.
fn take(shared: &Shared, g: &Gnoblin, block: &Block) {
    let (profiles, problems) = config::profiles_of(block);
    for problem in &problems {
        g.report_config(problem);
    }
    let names: Vec<&str> = profiles.iter().map(|profile| profile.name.as_str()).collect();
    g.log(&if names.is_empty() {
        "output-profiles: no profiles".to_owned()
    } else {
        format!("output-profiles: profiles {}", names.join(", "))
    });
    let mut state = shared.borrow_mut();
    state.profiles = profiles;
    state.last = None;
}

/// Logs a failure of a listener, which has nobody to return it to.
fn logged(g: &Gnoblin, result: gnoblin::Result<()>) {
    if let Err(error) = result {
        g.host().log_at(LogLevel::Warn, &format!("output-profiles: {error}"));
    }
}

/// What `output` reports of itself. The serial is the last part of its EDID identity (`MAN:product:serial`).
fn facts_of(output: &Output) -> gnoblin::Result<Facts> {
    let identity = output.identity()?;
    Ok(Facts {
        connector: output.connector()?,
        make: output.make()?,
        model: output.model()?,
        serial: identity.splitn(3, ':').nth(2).unwrap_or("").to_owned(),
    })
}

/// Chooses the profile for the monitors connected now and applies it, unless it is the one applied last for the same monitors.
fn settle(shared: &Shared, g: &Gnoblin) -> gnoblin::Result<()> {
    let mut outputs = Vec::new();
    for output in g.outputs()?.to_list()? {
        if output.alive()? {
            outputs.push(output);
        }
    }
    let facts = outputs.iter().map(facts_of).collect::<gnoblin::Result<Vec<_>>>()?;
    let mut connectors: Vec<String> = facts.iter().map(|facts| facts.connector.clone()).collect();
    connectors.sort();
    let chosen = {
        let mut state = shared.borrow_mut();
        let chosen = state
            .profiles
            .iter()
            .find_map(|profile| profile.assign(&facts).map(|assigned| (profile.clone(), assigned)));
        let decision = (
            chosen.as_ref().map(|(profile, _)| profile.name.clone()),
            connectors.clone(),
        );
        if state.last.as_ref() == Some(&decision) {
            return Ok(());
        }
        state.last = Some(decision);
        chosen
    };
    let Some((profile, assigned)) = chosen else {
        g.log(&format!(
            "output-profiles: no profile is for the connected outputs {}",
            connectors.join(", ")
        ));
        return Ok(());
    };
    g.log(&format!(
        "output-profiles: profile {} applies to {}",
        profile.name,
        connectors.join(", ")
    ));
    // The monitors the profile leaves on go first, so the session is never left with none on while the compositor drives them.
    let mut order: Vec<(usize, usize)> = assigned.into_iter().enumerate().collect();
    order.sort_by_key(|(entry, _)| profile.outputs[*entry].settings.enabled == Some(false));
    let transaction = OutputTransaction::new(&g.objects()?)?;
    let mut changed = Vec::new();
    for (entry, at) in order {
        let config = output_config(&profile.outputs[entry].settings);
        if config == OutputConfig::default() {
            continue;
        }
        transaction.add(&outputs[at], &config)?;
        changed.push(facts[at].connector.clone());
    }
    if changed.is_empty() {
        return Ok(());
    }
    let what = format!("output-profiles: profile {} ({})", profile.name, changed.join(", "));
    transaction.apply()?.catch(move |g, error, code| {
        g.host()
            .log_at(LogLevel::Warn, &format!("{what} was refused ({code}): {error}"));
        Ok(())
    })?;
    Ok(())
}

/// The `output.apply` argument of an entry's settings; a key the entry leaves out is left out.
fn output_config(settings: &Settings) -> OutputConfig {
    let Settings {
        mode,
        scale,
        supersample,
        transform,
        position,
        enabled,
        mirror_of,
    } = settings;
    OutputConfig {
        mode: mode.clone(),
        scale: *scale,
        supersample: *supersample,
        transform: transform.as_deref().and_then(transform_of),
        position_x: position.map(|(x, _)| x),
        position_y: position.map(|(_, y)| y),
        enabled: *enabled,
        mirror_of: mirror_of.clone(),
    }
}

/// The transform a word of [`config::TRANSFORMS`] names.
fn transform_of(word: &str) -> Option<OutputTransform> {
    Some(match word {
        "normal" => OutputTransform::Normal,
        "rotate-90" => OutputTransform::Rotate90,
        "rotate-180" => OutputTransform::Rotate180,
        "rotate-270" => OutputTransform::Rotate270,
        "flipped" => OutputTransform::Flipped,
        "flipped-90" => OutputTransform::Flipped90,
        "flipped-180" => OutputTransform::Flipped180,
        "flipped-270" => OutputTransform::Flipped270,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_transform_word_names_a_transform() {
        for word in config::TRANSFORMS {
            assert!(transform_of(word).is_some(), "{word}");
        }
    }

    #[test]
    fn an_entry_asks_only_for_the_keys_it_writes() {
        let settings = Settings {
            scale: Some(1.5),
            position: Some((1920, -40)),
            ..Settings::default()
        };
        assert_eq!(
            output_config(&settings),
            OutputConfig {
                scale: Some(1.5),
                position_x: Some(1920),
                position_y: Some(-40),
                ..OutputConfig::default()
            }
        );
        assert_eq!(output_config(&Settings::default()), OutputConfig::default());
    }
}
