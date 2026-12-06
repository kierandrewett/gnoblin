//! Bundled plugin `blur`: the blur behind windows, drawn as an effect program.
//!
//! The plugin builds one program from its settings (`program.rs`: halvings, Gaussian sweeps and a graded, tinted, grained resolve)
//! and gives it to the windows its `window` match names, as a `ProgramFilter` in the `backdrop_filter` of a std style selection:
//! one selection for each blurred window, by its id, made when the window is first blurred and kept until it closes. The style
//! cascade writes the program to the window's node, so a style of another plugin that sets the same window's `backdrop_filter`
//! at a higher scope wins, as for any style. A translucent window shows the blur; an opaque window hides it. With no `window`
//! no window is blurred.
//!
//! The settings and the match are the plugin's block of `config.kdl` (`config.rs`), which the core gives the plugin
//! (`g.config()`); a mistake is logged with its file and line. A saved change reaches `on_config` without a reload of the plugin:
//! the program is built again and every window is matched again. A window is matched again when its title or app id changes.

mod config;
mod program;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::host::LogLevel;
use gnoblin::std::prelude::*;
use gnoblin::std::{ClientStyle, Filter, ProgramFilter, ProgramPass, StyleQuery};
use gnoblin::{Client, Gnoblin};
use gnoblin_window_match::{Facts, Match};

use crate::config::Config;
use crate::program::Plan;

struct State {
    /// The program as the style's filter; `None` for a radius of 0, which blurs nothing.
    glass: Option<Filter>,
    /// The windows the blur is behind: those that pass it. `None` names no window.
    window: Option<Match>,
    /// The one style selection of each window the plugin blurred, by id.
    selections: HashMap<String, ClientStyle>,
    /// The windows that have the blur now, by id.
    blurred: HashSet<String>,
}

type Shared = Rc<RefCell<State>>;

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

/// What `block` says; every mistake is logged with its place.
fn read(g: &Gnoblin, block: &Block) -> Config {
    let (config, problems) = config::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    config
}

/// Takes in what the block says, and logs it.
fn take(shared: &Shared, g: &Gnoblin, config: &Config) {
    let mut state = shared.borrow_mut();
    state.glass = program::plan(&config.settings).map(|plan| filter(&plan));
    state.window.clone_from(&config.window);
    let look = if state.glass.is_some() {
        format!("radius {}", config.settings.radius)
    } else {
        "radius 0, no blur".to_owned()
    };
    let window = if state.window.is_some() {
        "a window match"
    } else {
        "no window match"
    };
    g.log(&format!("blur: {look}; {window}"));
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::new(RefCell::new(State {
        glass: None,
        window: None,
        selections: HashMap::new(),
        blurred: HashSet::new(),
    }));
    take(&shared, g, &read(g, &g.config()?));

    let clients = g.clients()?;
    {
        let shared = Rc::clone(&shared);
        clients
            .on_added(move |g, client: Client, _| logged(g, follow(&shared, g, &client, false)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        clients
            .on_title_changed(move |g, client, _| logged(g, follow(&shared, g, &client, false)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        clients
            .on_app_id_changed(move |g, client, _| logged(g, follow(&shared, g, &client, false)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_client_closed(move |g, client| logged(g, closed(&shared, &client)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            take(&shared, g, &read(g, block));
            logged(g, every(&shared, g, true));
        })?;
    }
    every(&shared, g, false)
}

/// Logs a failure of a listener, which has nobody to return it to.
fn logged(g: &Gnoblin, result: gnoblin::Result<()>) {
    if let Err(error) = result {
        g.host().log_at(LogLevel::Warn, &format!("blur: {error}"));
    }
}

/// Matches every open window; `again` gives the blur anew to the windows that keep it (the program changed).
fn every(shared: &Shared, g: &Gnoblin, again: bool) -> gnoblin::Result<()> {
    for client in g.clients()?.to_list()? {
        follow(shared, g, &client, again)?;
    }
    Ok(())
}

/// Gives `client` the blur when a match names it, and takes it away when none does. `again` sets it even when the window has it.
fn follow(shared: &Shared, g: &Gnoblin, client: &Client, again: bool) -> gnoblin::Result<()> {
    if !client.alive()? {
        return Ok(());
    }
    let id = client.id()?;
    let facts = Facts::of(client);
    let glass = {
        let state = shared.borrow();
        state
            .glass
            .clone()
            .filter(|_| state.window.as_ref().is_some_and(|test| test.matches(&facts)))
    };
    let had = shared.borrow().blurred.contains(&id);
    match glass {
        Some(glass) if again || !had => {
            selection(shared, g, &id)?.set_backdrop_filter(&[glass])?;
            shared.borrow_mut().blurred.insert(id);
        }
        None if had => {
            let kept = shared.borrow().selections.get(&id).cloned();
            if let Some(selection) = kept {
                selection.reset()?;
            }
            shared.borrow_mut().blurred.remove(&id);
        }
        _ => {}
    }
    Ok(())
}

/// The style selection of the window `id`, made the first time and kept: a selection of std is there until it is released, so a
/// new one for each change would leave the old one on.
fn selection(shared: &Shared, g: &Gnoblin, id: &str) -> gnoblin::Result<ClientStyle> {
    if let Some(kept) = shared.borrow().selections.get(id) {
        return Ok(kept.clone());
    }
    let made = ClientStyle::of_clients(&g.objects()?.std()?)?.where_(&StyleQuery {
        id: Some(id.to_owned()),
        ..StyleQuery::default()
    })?;
    shared.borrow_mut().selections.insert(id.to_owned(), made.clone());
    Ok(made)
}

/// A window closed: its selection is emptied and forgotten.
fn closed(shared: &Shared, client: &Client) -> gnoblin::Result<()> {
    let Ok(id) = client.id() else {
        return Ok(());
    };
    let selection = {
        let mut state = shared.borrow_mut();
        state.blurred.remove(&id);
        state.selections.remove(&id)
    };
    if let Some(selection) = selection {
        selection.reset()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::Settings;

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
}
