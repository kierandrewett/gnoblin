//! Bundled plugin `blur`: the blur behind windows, drawn as an effect program.
//!
//! The plugin builds one program from its settings (`program.rs`: halvings, Gaussian sweeps and a graded, tinted, grained resolve)
//! and gives it to windows as a `ProgramFilter` in the `backdrop_filter` of a std style selection: one selection for each blurred
//! window, by its id, made when the window is first blurred and kept until it closes. Two kinds of window get it:
//!
//! - A window a `rule` of the block names: the blur is behind the whole window, with the settings of the last rule that matches
//!   it (the block's settings, with the rule's own over them).
//! - Any other window whose client asks for a blur region with `ext-background-effect-v1` (the window node's `blur_region`): the
//!   blur, with the block's settings, is behind that region only, through a resolve that draws nothing outside its rectangles
//!   ([`program::masked_resolve`]).
//!
//! The style cascade writes the program to the window's node, so a style of another plugin that sets the same window's
//! `backdrop_filter` at a higher scope wins, as for any style. A translucent window shows the blur; an opaque window hides it.
//! With no rule and no region no window is blurred.
//!
//! A layer-shell surface (a bar, a dock, a launcher) is blurred when its node carries the tag `blur`, which the `layer-rules`
//! plugin writes for a rule with `blur true`: the program with the block's settings is the one effect of the surface's node
//! (`effects`, written by this plugin while the tag is there). A tag `blur-ignore-alpha=A` as well draws the blur only where the
//! surface's own pixels are more opaque than `A` (`program::alpha_masked_resolve`), so a bar with transparent gaps is not blurred
//! in them.
//!
//! The settings and the rules are the plugin's block of `config.kdl` (`config.rs`), which the core gives the plugin
//! (`g.config()`); a mistake is logged with its file and line. A saved change reaches `on_config` without a reload of the plugin:
//! the programs are built again and every window and layer surface is matched again. A window is matched again when its title
//! or app id changes, and when its client commits another region; a layer surface when its tags change.

mod config;
mod program;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientStyle, Filter, ProgramFilter, ProgramPass, StyleQuery};
use gnoblin::tree::{Effect, Node, NodeId, ProgramPass as NodePass, Value as NodeValue};
use gnoblin::{Client, Gnoblin, LogLevel};
use gnoblin_window_match::Facts;

use crate::config::Config;
use crate::program::Plan;

/// What a window is given.
#[derive(Clone, Debug, PartialEq)]
enum Look {
    /// The blur behind the whole window, with the plan of the rule at this index: the last rule that matches it.
    Whole(usize),
    /// The blur behind these rectangles only (`[x, y, width, height]` from the window's top-left): its client asked for them.
    Region(Vec<[f64; 4]>),
}

struct State {
    g: Gnoblin,
    /// The block's settings and rules.
    config: Config,
    /// The program of the block's settings, for a region; `None` for a radius of 0, which blurs nothing.
    plan: Option<Plan>,
    /// The program of each rule, in the order of `config.rules`; `None` for a radius of 0.
    plans: Vec<Option<Plan>>,
    /// The one style selection of each window the plugin blurred, by id.
    selections: HashMap<String, ClientStyle>,
    /// What each window that has the blur now was given, by id.
    looks: HashMap<String, Look>,
    /// The layer surfaces that have the blur now, by node id, with the alpha their blur ignores (`blur-ignore-alpha`).
    layers: HashMap<u64, Option<f64>>,
}

/// The tag of a layer surface's node that asks for the blur behind it.
const LAYER_TAG: &str = "blur";
/// The tag that draws a layer surface's blur only where the surface is more opaque than the number after it.
const IGNORE_ALPHA_TAG: &str = "blur-ignore-alpha=";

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

/// The filter that draws `look` with `plan`.
fn filter_of(plan: &Plan, look: &Look) -> Filter {
    match look {
        Look::Whole(_) => filter(plan, None),
        Look::Region(rects) => filter(plan, Some(program::masked_resolve(rects))),
    }
}

/// The program that draws `look`; `None` when its settings blur nothing.
fn plan_of<'s>(state: &'s State, look: &Look) -> Option<&'s Plan> {
    match look {
        Look::Whole(rule) => state.plans.get(*rule)?.as_ref(),
        Look::Region(_) => state.plan.as_ref(),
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
fn take(shared: &Shared, g: &Gnoblin, config: Config) {
    let mut state = shared.borrow_mut();
    state.plan = program::plan(&config.settings);
    state.plans = config.rules.iter().map(|rule| program::plan(&rule.settings)).collect();
    let look = if state.plan.is_some() {
        format!("radius {}", config.settings.radius)
    } else {
        "radius 0, no blur".to_owned()
    };
    let rules = if config.rules.is_empty() {
        "no rules".to_owned()
    } else {
        let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
        format!("rules {}", names.join(", "))
    };
    g.log(&format!("blur: {look}; {rules}"));
    state.config = config;
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::new(RefCell::new(State {
        g: g.clone(),
        config: Config::default(),
        plan: None,
        plans: Vec::new(),
        selections: HashMap::new(),
        looks: HashMap::new(),
        layers: HashMap::new(),
    }));
    take(&shared, g, read(g, &g.config()?));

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
        g.host()
            .on_node_created("surface", move |_, node| follow_layer(&shared, node, false))?;
    }
    {
        let shared = Rc::clone(&shared);
        g.host()
            .on_class_property_changed("surface", "tags", move |_, node, _| follow_layer(&shared, node, false))?;
    }
    {
        let shared = Rc::clone(&shared);
        g.host().on_node_destroyed("surface", move |_, node| {
            shared.borrow_mut().layers.remove(&node.id().0);
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            take(&shared, g, read(g, block));
            logged(g, every(&shared, g, true));
            logged(g, every_layer(&shared, g, true));
        })?;
    }
    every(&shared, g, false)?;
    every_layer(&shared, g, false)
}

/// Matches every layer surface again; `again` gives the blur anew to the ones that keep it (the program changed).
fn every_layer(shared: &Shared, g: &Gnoblin, again: bool) -> gnoblin::Result<()> {
    for node in g.host().layer_surfaces()? {
        follow_layer(shared, &node, again)?;
    }
    Ok(())
}

/// What the tags of a layer surface's node ask for: `None` for no blur, `Some(alpha)` for the blur, which ignores the pixels of
/// the surface at or below `alpha` when one is given. A threshold that is no number from 0 to 1 is left out.
fn layer_wish(tags: &[String]) -> Option<Option<f64>> {
    if !tags.iter().any(|tag| tag == LAYER_TAG) {
        return None;
    }
    let alpha = tags
        .iter()
        .filter_map(|tag| tag.strip_prefix(IGNORE_ALPHA_TAG)?.parse::<f64>().ok())
        .rfind(|alpha| (0.0..=1.0).contains(alpha));
    Some(alpha)
}

/// The program effect of `plan` for a layer surface; `alpha` masks its resolve by the surface's own pixels.
fn layer_effect(plan: &Plan, alpha: Option<f64>) -> Effect {
    let mut passes: Vec<NodePass> = plan
        .passes
        .iter()
        .map(|pass| NodePass {
            source: pass.source.to_owned(),
            first: pass.first.spelling(),
            second: String::new(),
            downscale: pass.downscale,
            params: pass.params.clone(),
        })
        .collect();
    if let (Some(alpha), Some(last)) = (alpha, passes.last_mut()) {
        last.source = program::alpha_masked_resolve(alpha);
        last.second = "content".to_owned();
    }
    Effect::program(passes, plan.pad)
}

/// Gives the layer surface of `node` the blur its tags ask for, with the block's settings, and takes it away when they no longer
/// do (or the block blurs nothing). A node that is no layer surface is left alone. `again` sets it even when the node has it.
fn follow_layer(shared: &Shared, node: &Node, again: bool) -> gnoblin::Result<()> {
    if !node.is_alive() || node.get_text("role")? != "layer" {
        return Ok(());
    }
    let tags = match node.get("tags")? {
        NodeValue::Texts(tags) => tags,
        _ => Vec::new(),
    };
    let id = node.id().0;
    let (wish, had) = {
        let state = shared.borrow();
        let wish = layer_wish(&tags).filter(|_| state.plan.is_some());
        (wish, state.layers.get(&id).copied())
    };
    if !again && wish == had {
        return Ok(());
    }
    match wish {
        Some(alpha) => {
            let effect = {
                let state = shared.borrow();
                let Some(plan) = state.plan.as_ref() else {
                    return Ok(());
                };
                layer_effect(plan, alpha)
            };
            node.set_effects(&[effect])?;
            shared.borrow_mut().layers.insert(id, alpha);
        }
        None if had.is_some() => {
            node.set_effects(&[])?;
            shared.borrow_mut().layers.remove(&id);
        }
        None => {}
    }
    Ok(())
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

/// Gives `client` the blur its rule or its region asks for, and takes it away when neither does. A window a rule names is
/// blurred whole with that rule's settings (none for a radius of 0), whatever region it asks for. `again` sets it even when the
/// window has it.
fn follow(shared: &Shared, g: &Gnoblin, client: &Client, again: bool) -> gnoblin::Result<()> {
    if !client.alive()? {
        return Ok(());
    }
    let id = client.id()?;
    let (rule, regions) = {
        let state = shared.borrow();
        (state.config.rule_for(&Facts::of(client)), state.plan.is_some())
    };
    let look = match rule {
        Some(rule) => Some(Look::Whole(rule)).filter(|look| plan_of(&shared.borrow(), look).is_some()),
        None if regions => region(g, &id)?.map(Look::Region),
        None => None,
    };
    let had = shared.borrow().looks.get(&id).cloned();
    if !again && look == had {
        return Ok(());
    }
    match look {
        Some(look) => {
            let glass = {
                let state = shared.borrow();
                let Some(plan) = plan_of(&state, &look) else {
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
        let Filter::Program(program) = filter_of(&plan, &Look::Whole(0)) else {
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
        let Filter::Program(whole) = filter_of(&plan, &Look::Whole(0)) else {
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
