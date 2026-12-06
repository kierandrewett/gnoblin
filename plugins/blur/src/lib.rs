//! Bundled plugin `blur`: the blur behind windows, drawn as an effect program.
//!
//! The plugin builds one program from its settings (`program.rs`: halvings, Gaussian sweeps and a graded, tinted, grained resolve)
//! and gives it to the windows its rules name, as a `ProgramFilter` in the `backdrop_filter` of a std style selection, one
//! selection for each rule. The style cascade writes the program to each window's node, so a style of another plugin that sets the
//! same windows' `backdrop_filter` at a higher scope wins, as for any style. A translucent window shows the blur; an opaque window
//! hides it. With no rule no window is blurred, as with the compositor's own blur before it.
//!
//! The settings and rules come from the plugin's block of `config.kdl` (`blur { radius 12 ... }`). Until the SDK reads a plugin's
//! own block, [`configured`] answers the defaults: the compositor's blur look, and no rule.

mod program;

use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;
use gnoblin::std::{ClientStyle, Filter, ProgramFilter, ProgramPass, StyleQuery};

use crate::program::{Plan, Settings};

/// Which windows the blur is behind: one rule of the plugin's block. Every field that is set must match the window exactly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WindowRule {
    /// The window's `app_id`.
    app_id: Option<String>,
    /// The window's title.
    title: Option<String>,
}

impl WindowRule {
    /// The std selection that holds the windows the rule names.
    fn query(&self) -> StyleQuery {
        StyleQuery {
            app_id: self.app_id.clone(),
            title: self.title.clone(),
            ..StyleQuery::default()
        }
    }
}

/// What the plugin's block of `config.kdl` says: how the blur looks, and which windows it is behind. The SDK does not read a
/// plugin's own block yet, so this is the defaults: the compositor's blur look and no rule.
fn configured(_g: &Gnoblin) -> (Settings, Vec<WindowRule>) {
    (Settings::default(), Vec::new())
}

/// The plan as the style's filter.
fn filter(plan: &Plan) -> Filter {
    ProgramFilter {
        passes: plan
            .passes
            .iter()
            .map(|pass| ProgramPass {
                source: pass.source.to_owned(),
                first: pass.first.spelling(),
                second: String::new(),
                downscale: u64::from(pass.downscale),
                params: pass.params.clone(),
            })
            .collect(),
        pad: plan.pad,
    }
    .into()
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (settings, rules) = configured(g);
    let Some(plan) = program::plan(&settings) else {
        return Ok(());
    };
    let glass = [filter(&plan)];
    let objects = g.objects()?.std()?;
    let every = ClientStyle::of_clients(&objects)?;
    for rule in &rules {
        every.where_(&rule.query())?.set_backdrop_filter(&glass)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_is_the_plan_pass_for_pass() {
        let plan = program::plan(&Settings::default()).expect("a blur");
        let Filter::Program(program) = filter(&plan) else {
            panic!("not a program");
        };
        assert_eq!(program.pad, plan.pad);
        assert_eq!(program.passes.len(), plan.passes.len());
        for (pass, planned) in program.passes.iter().zip(&plan.passes) {
            assert_eq!(pass.source, planned.source);
            assert_eq!(pass.first, planned.first.spelling());
            assert_eq!(pass.second, "");
            assert_eq!(pass.downscale, u64::from(planned.downscale));
            assert_eq!(pass.params, planned.params);
        }
    }

    #[test]
    fn a_rule_selects_on_the_fields_it_sets() {
        let rule = WindowRule {
            app_id: Some("foot".to_owned()),
            title: None,
        };
        let query = rule.query();
        assert_eq!(query.app_id.as_deref(), Some("foot"));
        assert_eq!(query.title, None);
        assert_eq!(query.id, None);
    }
}
