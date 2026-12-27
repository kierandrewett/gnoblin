//! Bundled plugin `layer-rules`: the rules of the `layer-rules` block of `config.kdl`, for layer-shell surfaces (bars, docks,
//! launchers, notifications that clients draw themselves).
//!
//! A rule matches a surface by the namespace its client gave it and the layer it asked for, and gives it, while it matches:
//!
//! - `blur true`: the tag `blur` on the surface's node, which the `blur` plugin answers with its blur behind the surface;
//!   `ignore-alpha A` adds the tag `blur-ignore-alpha=A`, and the blur is drawn only where the surface is more opaque than `A`.
//! - `opacity` and `corner-radius`: the node's `opacity` and `corner_radius`.
//! - `no-input true`: the surface's `pointer_through`, so the pointer passes through it (its popups still take it).
//!
//! When several rules match, the last one written decides each key it writes. A surface keeps the layer its client asked for:
//! the compositor does not let a plugin move a client's layer surface to another band.
//!
//! The block is read from `g.config()` and again at each save (`g.on_config`), and every surface is matched again; a key a
//! surface no longer gets goes back to its default (opacity 1, radius 0, no tags of this plugin, the pointer taken). A surface is
//! matched when it is created and when its client moves it to another layer. A mistake is logged with its file and line, and
//! leaves its rule out.

mod config;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::tree::{Node, Value};
use gnoblin::{Gnoblin, LogLevel};

use config::{Look, Rule};

/// The tag that asks the `blur` plugin for its blur behind the surface.
const BLUR_TAG: &str = "blur";
/// The tag that draws the blur only where the surface is more opaque than the number after it.
const IGNORE_ALPHA_TAG: &str = "blur-ignore-alpha=";

/// The rules in force and what each surface was given, by node id.
#[derive(Default)]
struct State {
    rules: Vec<Rule>,
    given: HashMap<u64, Given>,
}

/// What the plugin wrote to one surface's node, so that it can take back what a rule no longer gives.
#[derive(Clone, Debug, Default, PartialEq)]
struct Given {
    opacity: Option<f64>,
    corner_radius: Option<f64>,
    pointer_through: bool,
    tags: Vec<String>,
}

impl Given {
    /// What `look` writes to a surface.
    fn of(look: &Look) -> Given {
        let mut tags = Vec::new();
        if look.blur == Some(true) {
            tags.push(BLUR_TAG.to_owned());
            if let Some(alpha) = look.ignore_alpha {
                tags.push(format!("{IGNORE_ALPHA_TAG}{alpha}"));
            }
        }
        Given {
            opacity: look.opacity,
            corner_radius: look.corner_radius,
            pointer_through: look.no_input == Some(true),
            tags,
        }
    }
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::default();
    take(&shared, g, &g.config()?);
    // A listener's error is logged by the host (`CallbackResult`).
    {
        let shared = Rc::clone(&shared);
        g.host()
            .on_node_created("surface", move |_, node| follow(&shared, node))?;
    }
    {
        let shared = Rc::clone(&shared);
        g.host()
            .on_class_property_changed("surface", "layer", move |_, node, _| follow(&shared, node))?;
    }
    {
        let shared = Rc::clone(&shared);
        g.host().on_node_destroyed("surface", move |_, node| {
            shared.borrow_mut().given.remove(&node.id().0);
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            take(&shared, g, block);
            if let Err(error) = every(&shared, g) {
                g.host().log_at(LogLevel::Warn, &format!("layer-rules: {error}"));
            }
        })?;
    }
    every(&shared, g)
}

/// Takes in the rules of `block`; each mistake is reported with its place, and the rules read are logged.
fn take(shared: &Shared, g: &Gnoblin, block: &Block) {
    let (rules, problems) = config::rules_of(block);
    for problem in &problems {
        g.report_config(problem);
    }
    let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
    g.log(&if names.is_empty() {
        "layer-rules: no rules".to_owned()
    } else {
        format!("layer-rules: rules {}", names.join(", "))
    });
    shared.borrow_mut().rules = rules;
}

/// Matches every layer surface again.
fn every(shared: &Shared, g: &Gnoblin) -> gnoblin::Result<()> {
    for node in g.host().layer_surfaces()? {
        follow(shared, &node)?;
    }
    Ok(())
}

/// Gives the layer surface of `node` what the rules that match it now say, and takes back what they no longer give. A node that
/// is no layer surface, or has gone, is left alone.
fn follow(shared: &Shared, node: &Node) -> gnoblin::Result<()> {
    if !node.is_alive() || node.get_text("role")? != "layer" {
        return Ok(());
    }
    let namespace = node.get_text("namespace")?;
    let layer = node.get_text("layer")?;
    let id = node.id().0;
    let (want, had) = {
        let state = shared.borrow();
        let look = state
            .rules
            .iter()
            .filter(|rule| rule.test.matches(&namespace, &layer))
            .fold(Look::default(), |look, rule| look.then(&rule.look));
        (Given::of(&look), state.given.get(&id).cloned().unwrap_or_default())
    };
    if want == had {
        return Ok(());
    }
    if want.opacity != had.opacity {
        node.set("opacity", want.opacity.unwrap_or(1.0))?;
    }
    if want.corner_radius != had.corner_radius {
        node.set("corner_radius", want.corner_radius.unwrap_or(0.0))?;
    }
    if want.pointer_through != had.pointer_through {
        node.set("pointer_through", want.pointer_through)?;
    }
    if want.tags != had.tags {
        // Tags another plugin wrote stay: only the ones this plugin gave are taken out.
        let mut tags = match node.get("tags")? {
            Value::Texts(tags) => tags,
            _ => Vec::new(),
        };
        tags.retain(|tag| !had.tags.contains(tag));
        tags.extend(want.tags.iter().cloned());
        node.set("tags", Value::Texts(tags))?;
    }
    shared.borrow_mut().given.insert(id, want);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blur_with_an_alpha_is_two_tags_and_an_alpha_without_the_blur_is_none() {
        let look = Look {
            blur: Some(true),
            ignore_alpha: Some(0.25),
            opacity: Some(0.8),
            no_input: Some(true),
            ..Look::default()
        };
        assert_eq!(
            Given::of(&look),
            Given {
                opacity: Some(0.8),
                corner_radius: None,
                pointer_through: true,
                tags: vec!["blur".to_owned(), "blur-ignore-alpha=0.25".to_owned()],
            }
        );
        let alpha_only = Look {
            ignore_alpha: Some(0.25),
            no_input: Some(false),
            ..Look::default()
        };
        assert_eq!(Given::of(&alpha_only), Given::default());
    }
}
