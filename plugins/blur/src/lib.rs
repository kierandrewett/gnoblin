//! Bundled plugin `blur`: the blur behind windows, drawn as an effect program.
//!
//! The plugin builds one program from its settings (`program.rs`: halvings, Gaussian sweeps and a graded, tinted, grained resolve)
//! and gives it to windows as a `ProgramFilter` in the `backdrop_filter` of a std style selection: one selection for each blurred
//! window, by its id, made when the window is first blurred and kept until it closes. Two kinds of window get it:
//!
//! - A window the block's `window` match names: the blur is behind the whole window.
//! - Any other window whose client asks for a blur region with `ext-background-effect-v1` (the window node's `blur_region`): the
//!   blur is behind that region only, through a resolve that draws nothing outside its rectangles
//!   ([`program::masked_resolve`]).
//!
//! The style cascade writes the program to the window's node, so a style of another plugin that sets the same window's
//! `backdrop_filter` at a higher scope wins, as for any style. A translucent window shows the blur; an opaque window hides it.
//! With no `window` and no region no window is blurred.
//!
//! The settings and the match are the plugin's block of `config.kdl` (`config.rs`), which the core gives the plugin
//! (`g.config()`); a mistake is logged with its file and line. A saved change reaches `on_config` without a reload of the plugin:
//! the program is built again and every window is matched again. A window is matched again when its title or app id changes, and
//! when its client commits another region.

mod config;
mod program;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::host::{LogLevel, NodeId, Value as NodeValue};
use gnoblin::std::prelude::*;
use gnoblin::std::{ClientStyle, Filter, ProgramFilter, ProgramPass, StyleQuery};
use gnoblin::{Client, Gnoblin};
use gnoblin_window_match::{Facts, Match};

use crate::config::Config;
use crate::program::Plan;

/// What a window is given.
#[derive(Clone, Debug, PartialEq)]
enum Look {
    /// The blur behind the whole window: the `window` match names it.
    Whole,
    /// The blur behind these rectangles only (`[x, y, width, height]` from the window's top-left): its client asked for them.
    Region(Vec<[f64; 4]>),
}

struct State {
    g: Gnoblin,
    /// The program; `None` for a radius of 0, which blurs nothing.
    plan: Option<Plan>,
    /// The windows the blur is behind whole: those that pass it. `None` names no window.
    window: Option<Match>,
    /// The one style selection of each window the plugin blurred, by id.
    selections: HashMap<String, ClientStyle>,
    /// What each window that has the blur now was given, by id.
    looks: HashMap<String, Look>,
}

type Shared = Rc<RefCell<State>>;

/// The plan as the style's filter; `resolve`, when given, is the source of its last pass instead of the plan's.
fn filter(plan: &Plan, resolve: Option<String>) -> Filter {
    let mut passes: Vec<ProgramPass> = plan
        .passes
        .iter()
        .map(|pass| ProgramPass {
            source: pass.source.to_owned(),
            first: pass.first.spelling(),
            second: String::new(),
            downscale: u64::from(pass.downscale),
            params: pass.params.clone(),
        })
        .collect();
    if let (Some(resolve), Some(last)) = (resolve, passes.last_mut()) {
        last.source = resolve;
    }
    ProgramFilter { passes, pad: plan.pad }.into()
}

/// The filter that draws `look`.
fn filter_of(plan: &Plan, look: &Look) -> Filter {
    match look {
        Look::Whole => filter(plan, None),
        Look::Region(rects) => filter(plan, Some(program::masked_resolve(rects))),
    }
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
    state.plan = program::plan(&config.settings);
    state.window.clone_from(&config.window);
    let look = if state.plan.is_some() {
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
        g: g.clone(),
        plan: None,
        window: None,
        selections: HashMap::new(),
        looks: HashMap::new(),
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
        g.host()
            .on_class_property_changed("window", "blur_region", move |_, node, _| {
                let g = shared.borrow().g.clone();
                let client = g.clients()?.get_by_id(&node.id().0.to_string())?;
                match client {
                    Some(client) => follow(&shared, &g, &client, false),
                    None => Ok(()),
                }
            })?;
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

/// The blur region the client of the window `id` asks for, as its node's `blur_region` holds it; `None` for none.
fn region(g: &Gnoblin, id: &str) -> gnoblin::Result<Option<Vec<[f64; 4]>>> {
    let Ok(node) = id.parse::<u64>() else {
        return Ok(None);
    };
    let NodeValue::List(numbers) = g.host().window(NodeId(node))?.get("blur_region")? else {
        return Ok(None);
    };
    let rects: Vec<[f64; 4]> = numbers.as_chunks::<4>().0.to_vec();
    Ok((!rects.is_empty()).then_some(rects))
}

/// Gives `client` the blur its match or its region asks for, and takes it away when neither does. `again` sets it even when the
/// window has it.
fn follow(shared: &Shared, g: &Gnoblin, client: &Client, again: bool) -> gnoblin::Result<()> {
    if !client.alive()? {
        return Ok(());
    }
    let id = client.id()?;
    let (blurs, whole) = {
        let state = shared.borrow();
        let facts = Facts::of(client);
        (
            state.plan.is_some(),
            state.window.as_ref().is_some_and(|test| test.matches(&facts)),
        )
    };
    let look = match (blurs, whole) {
        (false, _) => None,
        (true, true) => Some(Look::Whole),
        (true, false) => region(g, &id)?.map(Look::Region),
    };
    let had = shared.borrow().looks.get(&id).cloned();
    if !again && look == had {
        return Ok(());
    }
    match look {
        Some(look) => {
            let glass = {
                let state = shared.borrow();
                let Some(plan) = &state.plan else {
                    return Ok(());
                };
                filter_of(plan, &look)
            };
            selection(shared, g, &id)?.set_backdrop_filter(&[glass])?;
            shared.borrow_mut().looks.insert(id, look);
        }
        None if had.is_some() => {
            let kept = shared.borrow().selections.get(&id).cloned();
            if let Some(selection) = kept {
                selection.reset()?;
            }
            shared.borrow_mut().looks.remove(&id);
        }
        None => {}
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
        state.looks.remove(&id);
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
        let Filter::Program(program) = filter_of(&plan, &Look::Whole) else {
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
    fn a_region_changes_only_the_resolve() {
        let plan = program::plan(&Settings::default()).expect("a blur");
        let rects = vec![[0.0, 0.0, 40.0, 20.0]];
        let Filter::Program(whole) = filter_of(&plan, &Look::Whole) else {
            panic!("not a program");
        };
        let Filter::Program(masked) = filter_of(&plan, &Look::Region(rects.clone())) else {
            panic!("not a program");
        };
        let last = masked.passes.len() - 1;
        assert_eq!(masked.passes[..last], whole.passes[..last]);
        assert_eq!(masked.passes[last].source, program::masked_resolve(&rects));
        assert_eq!(masked.passes[last].params, whole.passes[last].params);
        assert_eq!(masked.pad, whole.pad);
    }
}
