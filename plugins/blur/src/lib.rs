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
//! A node that asks for the blur by its tags is blurred too: a layer-shell surface (a bar, a dock, a launcher) and a node a
//! plugin made (a `buffer` or a `node`). The tag is `blur`, which the `layer-rules` plugin writes for a rule with `blur true`
//! and a plugin writes on its own nodes: the program with the block's settings is the one effect of the node (`effects`,
//! written by this plugin while the tag is there). A tag `blur-ignore-alpha=A` as well draws the blur only where the node's own
//! pixels are more opaque than `A` (`program::alpha_masked_resolve`), so a bar with transparent gaps is not blurred in them.
//!
//! The settings and the rules are the plugin's block of `config.kdl` (`config.rs`), which the core gives the plugin
//! (`g.config()`); a mistake is logged with its file and line. A saved change reaches `on_config` without a reload of the plugin:
//! the programs are built again and every window and tagged node is matched again. A window is matched again when its title
//! or app id changes, and when its client commits another region; a tagged node when its tags change.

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
    /// The nodes that have the blur now because their tags ask for it, by node id, with the alpha their blur ignores
    /// (`blur-ignore-alpha`).
    nodes: HashMap<u64, Option<f64>>,
}

/// The tag of a node that asks for the blur behind it.
const BLUR_TAG: &str = "blur";
/// The tag that draws a node's blur only where the node is more opaque than the number after it.
const IGNORE_ALPHA_TAG: &str = "blur-ignore-alpha=";
/// The classes of the nodes that ask for the blur by their tags: layer-shell surfaces, and the nodes plugins make.
const TAGGED_CLASSES: [&str; 3] = ["surface", "buffer", "node"];

type Shared = Rc<RefCell<State>>;

/// The plan as the style's filter; `resolve`, when given, is the source of its last pass instead of the plan's.
fn filter(plan: &Plan, resolve: Option<String>) -> Filter {
    let mut passes: Vec<ProgramPass> = plan
        .passes
        .iter()
        .map(|pass| ProgramPass {
            source: pass.source.clone(),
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
        Look::Region(rects) => filter(plan, Some(program::masked_resolve(rects, plan.reduction))),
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
        nodes: HashMap::new(),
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
    for class in TAGGED_CLASSES {
        {
            let shared = Rc::clone(&shared);
            g.host()
                .on_node_created(class, move |_, node| follow_node(&shared, node, false))?;
        }
        {
            let shared = Rc::clone(&shared);
            g.host()
                .on_class_property_changed(class, "tags", move |_, node, _| follow_node(&shared, node, false))?;
        }
        {
            let shared = Rc::clone(&shared);
            g.host().on_node_destroyed(class, move |_, node| {
                shared.borrow_mut().nodes.remove(&node.id().0);
            })?;
        }
    }
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            take(&shared, g, read(g, block));
            logged(g, every(&shared, g, true));
            logged(g, every_node(&shared, g, true));
        })?;
    }
    every(&shared, g, false)?;
    every_node(&shared, g, false)
}

/// Whether a node of `class` is one the blur follows by its tags: a layer-shell surface (the `surface` node of `role` `layer`), or
/// a node a plugin made, a `buffer` or a `node`. A window, a popup and the compositor's other nodes are blurred by rules and
/// regions, not by tags.
fn takes_tags(class: &str, role: &str) -> bool {
    match class {
        "surface" => role == "layer",
        "buffer" | "node" => true,
        _ => false,
    }
}

/// Every node that can ask for the blur by its tags: the layer surfaces, and the `buffer` and `node` nodes in the tree.
fn tagged_candidates(g: &Gnoblin) -> gnoblin::Result<Vec<Node>> {
    let host = g.host();
    let mut found = host.layer_surfaces()?;
    let mut pending = vec![host.root()?];
    while let Some(node) = pending.pop() {
        // A node that went while the tree was walked is no longer there to blur.
        pending.extend(node.children().unwrap_or_default());
        if node.class_name().is_ok_and(|class| takes_tags(&class, "")) {
            found.push(node);
        }
    }
    Ok(found)
}

/// Matches every node that can ask for the blur by its tags again; `again` gives the blur anew to the ones that keep it (the
/// program changed).
fn every_node(shared: &Shared, g: &Gnoblin, again: bool) -> gnoblin::Result<()> {
    for node in tagged_candidates(g)? {
        follow_node(shared, &node, again)?;
    }
    Ok(())
}

/// What the tags of a node ask for: `None` for no blur, `Some(alpha)` for the blur, which ignores the pixels of the node at or
/// below `alpha` when one is given. A threshold that is no number from 0 to 1 is left out.
fn wish(tags: &[String]) -> Option<Option<f64>> {
    if !tags.iter().any(|tag| tag == BLUR_TAG) {
        return None;
    }
    let alpha = tags
        .iter()
        .filter_map(|tag| tag.strip_prefix(IGNORE_ALPHA_TAG)?.parse::<f64>().ok())
        .rfind(|alpha| (0.0..=1.0).contains(alpha));
    Some(alpha)
}

/// The program effect of `plan` for a node that asks for the blur; `alpha` masks its resolve by the node's own pixels.
fn node_effect(plan: &Plan, alpha: Option<f64>) -> Effect {
    let mut passes: Vec<NodePass> = plan
        .passes
        .iter()
        .map(|pass| NodePass {
            source: pass.source.clone(),
            first: pass.first.spelling(),
            second: String::new(),
            downscale: pass.downscale,
            params: pass.params.clone(),
        })
        .collect();
    if let (Some(alpha), Some(last)) = (alpha, passes.last_mut()) {
        last.source = program::alpha_masked_resolve(alpha, plan.reduction);
        last.second = "content".to_owned();
    }
    Effect::program(passes, plan.pad)
}

/// Gives `node` the blur its tags ask for, with the block's settings, and takes it away when they no longer do (or the block
/// blurs nothing). The blur is the one effect of the node while the tag is there, so it replaces any `effects` another plugin
/// wrote; when the tag goes the list is empty. A node that takes no tags (`takes_tags`) is left alone. `again` sets it even when
/// the node has it.
fn follow_node(shared: &Shared, node: &Node, again: bool) -> gnoblin::Result<()> {
    if !node.is_alive() {
        return Ok(());
    }
    let class = node.class_name()?;
    let role = if class == "surface" {
        node.get_text("role")?
    } else {
        String::new()
    };
    if !takes_tags(&class, &role) {
        return Ok(());
    }
    let tags = match node.get("tags")? {
        NodeValue::Texts(tags) => tags,
        _ => Vec::new(),
    };
    let id = node.id().0;
    let (asked, had) = {
        let state = shared.borrow();
        let asked = wish(&tags).filter(|_| state.plan.is_some());
        (asked, state.nodes.get(&id).copied())
    };
    if !again && asked == had {
        return Ok(());
    }
    match asked {
        Some(alpha) => {
            let effect = {
                let state = shared.borrow();
                let Some(plan) = state.plan.as_ref() else {
                    return Ok(());
                };
                node_effect(plan, alpha)
            };
            node.set_effects(&[effect])?;
            shared.borrow_mut().nodes.insert(id, alpha);
        }
        None if had.is_some() => {
            node.set_effects(&[])?;
            shared.borrow_mut().nodes.remove(&id);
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
        assert_eq!(
            masked.passes[last].source,
            program::masked_resolve(&rects, plan.reduction)
        );
        assert_eq!(masked.passes[last].params, whole.passes[last].params);
        assert_eq!(masked.pad, whole.pad);
    }

    fn tags(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn the_tags_ask_for_the_blur_and_its_alpha_threshold() {
        assert_eq!(wish(&tags(&[])), None, "no tag, no blur");
        assert_eq!(
            wish(&tags(&["blur-ignore-alpha=0.3"])),
            None,
            "a threshold alone asks for nothing"
        );
        assert_eq!(
            wish(&tags(&["bar", "blur"])),
            Some(None),
            "the blur over the whole node"
        );
        assert_eq!(wish(&tags(&["blur", "blur-ignore-alpha=0.3"])), Some(Some(0.3)));
        assert_eq!(
            wish(&tags(&["blur", "blur-ignore-alpha=0.2", "blur-ignore-alpha=0.6"])),
            Some(Some(0.6)),
            "the last threshold decides"
        );
        assert_eq!(
            wish(&tags(&["blur", "blur-ignore-alpha=2", "blur-ignore-alpha=soft"])),
            Some(None),
            "a threshold that is no number from 0 to 1 is left out"
        );
    }

    #[test]
    fn layer_surfaces_and_the_nodes_plugins_make_take_tags_and_windows_do_not() {
        assert!(takes_tags("surface", "layer"));
        assert!(
            !takes_tags("surface", "toplevel"),
            "a window's surface is blurred by rules"
        );
        assert!(takes_tags("buffer", ""));
        assert!(takes_tags("node", ""));
        for class in ["window", "view", "camera", "screen", "seat", "lock"] {
            assert!(!takes_tags(class, ""), "{class}");
        }
        assert_eq!(
            TAGGED_CLASSES,
            ["surface", "buffer", "node"],
            "a listener for each class that takes tags"
        );
    }

    #[test]
    fn a_node_gets_the_plan_and_an_alpha_threshold_masks_only_the_resolve() {
        let plan = program::plan(&Settings::default()).expect("a blur");
        let whole = node_effect(&plan, None);
        assert_eq!(whole.pad, plan.pad);
        assert_eq!(whole.program.len(), plan.passes.len());
        let masked = node_effect(&plan, Some(0.25));
        let last = whole.program.len() - 1;
        assert_eq!(masked.program[..last], whole.program[..last]);
        assert_eq!(
            masked.program[last].source,
            program::alpha_masked_resolve(0.25, plan.reduction)
        );
        assert_eq!(
            masked.program[last].second, "content",
            "the resolve reads the node's own pixels"
        );
        assert_eq!(masked.pad, whole.pad);
    }
}
