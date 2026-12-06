//! Bundled plugin `window-rules`: the `window-rules` block of `config.kdl`. Each `rule` matches windows (app id, title, X11 class
//! and instance, kind, Xwayland, parent, workspace, output) and says how they open and how they look.
//!
//! - What a window gets when it opens (float or tile, size, position, centre, cascade, workspace, output, focus, fullscreen, maximised) is
//!   applied once, when it first maps, and never again: a title that changes later cannot move a window the user moved.
//! - What a window has while it matches (keep above, sticky, no frame, idle inhibition, opacity and the look) follows the window:
//!   a title or app id that changes into or out of a rule's match turns it on or off.
//! - The block comes from the core (`g.config()`), so a mistake is logged with its file and line, and a rule with a mistake is
//!   left out. A saved change reaches `on_config` without a reload of the plugin: what windows have while they match is worked out
//!   again for every window; what they get when they open applies to windows opened after it, and again to the open ones only for
//!   a rule that says `reapply-on-reload true`.
//!
//! The look goes through std's style cascade: each window the rules style gets one selection (`ClientStyle.where_` by its id),
//! under the window's own style, so a plugin that styles one window still wins. No frame is the node tag `frameless`, which the
//! bundled `window-frames` honours. Turn the plugin off with `window-rules false`.

mod config;
mod rules;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::host::{LogLevel, NodeId, Value as NodeValue};
use gnoblin::std::prelude::*;
use gnoblin::std::{
    Border as StyleBorder, ClientStyle, CornerRadius, LayoutRect, Shadow as StyleShadow, StyleQuery, WindowState,
    Workspace, Workspaces,
};
use gnoblin::{Client, IdleInhibitor};

use rules::{Facts, Frame, IdleInhibit, OnOpen, Rule, WhileMatched, resolve};

/// The node tag that asks the frame plugin to leave a window bare.
const FRAMELESS_TAG: &str = "frameless";
/// Who holds the idle inhibition, as the session lists it.
const IDLE_HOLDER: &str = "window-rules";

struct State {
    g: Gnoblin,
    rules: Vec<Rule>,
    /// What each open window, by id, was last given of [`WhileMatched`].
    applied: HashMap<String, WhileMatched>,
    /// The one style selection of each window the rules styled, by id.
    selections: HashMap<String, ClientStyle>,
    /// The windows a rule makes sticky.
    sticky: HashSet<String>,
    /// The windows that had the keyboard, the latest last: a window that opens without taking it gives it back to the one before it,
    /// which std may have already taken it from.
    focus_order: Vec<String>,
    inhibitor: Option<IdleInhibitor>,
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let rules = read(g, &host.config()?);
    let shared: Shared = Rc::new(RefCell::new(State {
        g: g.clone(),
        rules,
        applied: HashMap::new(),
        selections: HashMap::new(),
        sticky: HashSet::new(),
        focus_order: Vec::new(),
        inhibitor: None,
    }));
    g.log(&format!(
        "window-rules: rules in force: {}",
        names(&shared.borrow().rules)
    ));

    let clients = g.clients()?;
    {
        let shared = Rc::clone(&shared);
        clients
            .on_added(move |g, client: Client, _| {
                // After every plugin heard of the window: std placed it and decided its focus, and the rule has the last word.
                let shared = Rc::clone(&shared);
                let timer = g.host().after(0, move |_| {
                    let g = shared.borrow().g.clone();
                    opened(&shared, &g, &client)
                });
                logged(g, timer.map(drop).map_err(Into::into));
            })?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        clients
            .on_title_changed(move |g, client, _| logged(g, follow(&shared, g, &client)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        clients
            .on_app_id_changed(move |g, client, _| logged(g, follow(&shared, g, &client)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_client_closed(move |g, client| logged(g, closed(&shared, g, &client)))?
            .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.on_client_focus_changed(move |g, client, focused| {
            if focused && let Ok(id) = client.id() {
                let mut state = shared.borrow_mut();
                state.focus_order.retain(|held| *held != id);
                state.focus_order.push(id);
            }
            logged(g, refresh_idle(&shared, g));
        })?
        .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.host()
            .on_class_property_changed("window", "fullscreen", move |_, _, _| {
                let g = shared.borrow().g.clone();
                refresh_idle(&shared, &g)
            })?;
    }
    watch_workspaces(&shared, g)?;
    {
        let shared = Rc::clone(&shared);
        host.on_config(move |_, block| {
            let g = shared.borrow().g.clone();
            logged(&g, reread(&shared, &g, block));
        })?;
    }
    // A window that was open before the plugin started had its opening already: it gets only what it has while it matches.
    for client in clients.to_list()? {
        follow(&shared, g, &client)?;
    }
    Ok(())
}

/// Logs a failure of a listener, which has nobody to return it to.
fn logged(g: &Gnoblin, result: gnoblin::Result<()>) {
    if let Err(error) = result {
        g.host().log_at(LogLevel::Warn, &format!("window-rules: {error}"));
    }
}

/// The rules of `block`; every mistake is logged with its place.
fn read(g: &Gnoblin, block: &Block) -> Vec<Rule> {
    let (rules, problems) = config::rules_of(block);
    for problem in &problems {
        g.host().report_config(problem);
    }
    rules
}

/// The names of `rules`, in order, for the log.
fn names(rules: &[Rule]) -> String {
    if rules.is_empty() {
        return "none".to_owned();
    }
    rules
        .iter()
        .map(|rule| rule.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a rule can test of `client`, as it is now.
fn facts(client: &Client) -> Facts {
    Facts::of(client)
}

/// A window mapped: what it gets when it opens, then what it has while it matches. std puts the windows kept above back over it.
fn opened(shared: &Shared, g: &Gnoblin, client: &Client) -> gnoblin::Result<()> {
    if !client.alive()? {
        return Ok(());
    }
    let (on_open, _) = resolve(&shared.borrow().rules, &facts(client));
    let id = client.id()?;
    let before = shared
        .borrow()
        .focus_order
        .iter()
        .rev()
        .find(|held| **held != id)
        .cloned();
    open(g, client, &on_open, before.as_deref())?;
    follow(shared, g, client)
}

/// Applies what a window gets when it opens. `before` is the window that had the keyboard before it opened.
fn open(g: &Gnoblin, client: &Client, on_open: &OnOpen, before: Option<&str>) -> gnoblin::Result<()> {
    let std = g.objects()?.std()?;
    let name = client.app_id().unwrap_or_default();
    if let Some(id) = &on_open.workspace {
        match Workspaces::get(&std)?.by_id(id)? {
            Some(workspace) => {
                client.move_to_workspace(&workspace)?;
            }
            None => g.host().log_at(
                LogLevel::Warn,
                &format!("window-rules: there is no workspace `{id}` for {name} to open on"),
            ),
        }
    }
    if let Some(wanted) = &on_open.output {
        let output = g
            .outputs()?
            .to_list()?
            .into_iter()
            .find(|output| output.name().is_ok_and(|output| &output == wanted));
        match output {
            Some(output) => {
                client.move_to_output(&output)?;
            }
            None => g.host().log_at(
                LogLevel::Warn,
                &format!("window-rules: there is no output `{wanted}` for {name} to open on"),
            ),
        }
    }
    if let Some(floating) = on_open.floating {
        client.set_floating(floating)?;
    }
    if on_open.places() {
        place(g, client, on_open)?;
    }
    let window_state = WindowState::get(&std)?;
    if on_open.maximised == Some(true) {
        window_state.maximise(client)?;
    }
    if on_open.fullscreen == Some(true) {
        window_state.enter_fullscreen(client)?;
    }
    match on_open.focus {
        Some(true) => {
            client.focus()?;
            window_state.raise(client)?;
        }
        // The window that had the keyboard before keeps it, whether or not the focus policy gave the new one the keyboard yet (the
        // tree may not say so by now). With none, the new window keeps it: there is nobody to give it to.
        Some(false) => {
            let earlier = before.and_then(|id| g.clients().ok()?.get_by_id(id).ok().flatten());
            if let Some(earlier) = earlier.filter(|earlier| earlier.alive().unwrap_or(false)) {
                earlier.focus()?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Floats the window at the size and place its rules give, on the work area of its output, and puts it there now. The size is the
/// content's; the position and the centring are the frame's (the content with the room its frame takes round it). A frame that comes
/// later keeps its place: std moves the content in by what the frame takes. With `cascade true`, a centred or positioned window steps
/// down and right off the windows already on its output and workspace ([`rules::cascade`]).
fn place(g: &Gnoblin, client: &Client, on_open: &OnOpen) -> gnoblin::Result<()> {
    let Some(area) = client.output()?.map(|output| output.area()).transpose()?.flatten() else {
        return Ok(());
    };
    let inset = client.frame_inset()?;
    let (width, height) = match on_open.size {
        Some((width, height)) => (width.resolve(area.width), height.resolve(area.height)),
        None => (client.width()?, client.height()?),
    };
    let (frame_width, frame_height) = (width + inset.left + inset.right, height + inset.top + inset.bottom);
    let (x, y) = if on_open.centre == Some(true) {
        (
            area.x + (area.width - frame_width) / 2.0 + inset.left,
            area.y + (area.height - frame_height) / 2.0 + inset.top,
        )
    } else if let Some((x, y)) = on_open.position {
        (
            area.x + x.resolve(area.width) + inset.left,
            area.y + y.resolve(area.height) + inset.top,
        )
    } else {
        (client.x()?, client.y()?)
    };
    let (x, y) = if on_open.cascade == Some(true) && (on_open.centre == Some(true) || on_open.position.is_some()) {
        let wanted = Frame {
            x: x - inset.left,
            y: y - inset.top,
            width: frame_width,
            height: frame_height,
        };
        let room = Frame {
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
        };
        let spot = rules::cascade(wanted, &neighbours(g, client)?, room);
        (spot.x + inset.left, spot.y + inset.top)
    } else {
        (x, y)
    };
    let rect = LayoutRect {
        x: x.round(),
        y: y.round(),
        width: width.round(),
        height: height.round(),
    };
    if on_open.floating.is_none() {
        client.set_floating(true)?;
    }
    client.set_floating_bounds_with(&rect)?;
    client.set_x(rect.x)?;
    client.set_y(rect.y)?;
    client.set_width(rect.width)?;
    client.set_height(rect.height)?;
    Ok(())
}

/// The frames of the other windows on `client`'s output and workspace, which `cascade true` steps a window off.
fn neighbours(g: &Gnoblin, client: &Client) -> gnoblin::Result<Vec<Frame>> {
    let id = client.id()?;
    let output = client.output()?.map(|output| output.id()).transpose()?;
    let workspace = client.workspace()?.map(|workspace| workspace.id()).transpose()?;
    let mut frames = Vec::new();
    for other in g.clients()?.to_list()? {
        if other.id()? == id || !other.alive()? {
            continue;
        }
        let other_output = other.output()?.map(|output| output.id()).transpose()?;
        let other_workspace = other.workspace()?.map(|workspace| workspace.id()).transpose()?;
        if other_output != output || other_workspace != workspace {
            continue;
        }
        let inset = other.frame_inset()?;
        frames.push(Frame {
            x: other.x()? - inset.left,
            y: other.y()? - inset.top,
            width: other.width()? + inset.left + inset.right,
            height: other.height()? + inset.top + inset.bottom,
        });
    }
    Ok(frames)
}

/// Gives `client` what its rules say it has while it matches, and takes away what it no longer matches.
fn follow(shared: &Shared, g: &Gnoblin, client: &Client) -> gnoblin::Result<()> {
    if !client.alive()? {
        return Ok(());
    }
    let id = client.id()?;
    let (_, wanted) = resolve(&shared.borrow().rules, &facts(client));
    let had = shared.borrow().applied.get(&id).cloned().unwrap_or_default();
    if wanted == had && shared.borrow().applied.contains_key(&id) {
        return Ok(());
    }
    let std = g.objects()?.std()?;
    // The rule's word only: a choice the user made (the window menu's Always on top) wins over it, and std raises a window kept above
    // now.
    let above = wanted.keep_above == Some(true);
    if above != (had.keep_above == Some(true)) {
        client.set_keep_above_rule(above)?;
    }
    let frameless = wanted.frameless == Some(true);
    if frameless != (had.frameless == Some(true)) {
        tag_frameless(g, &id, frameless)?;
    }
    if wanted.styles() || had.styles() {
        let differs = (
            wanted.opacity,
            wanted.corner_radius,
            &wanted.background,
            &wanted.border,
            &wanted.shadow,
        ) != (
            had.opacity,
            had.corner_radius,
            &had.background,
            &had.border,
            &had.shadow,
        );
        if differs {
            style(shared, &std, &id, &wanted)?;
        }
    }
    {
        let mut state = shared.borrow_mut();
        if wanted.sticky == Some(true) {
            state.sticky.insert(id.clone());
        } else {
            state.sticky.remove(&id);
        }
        state.applied.insert(id, wanted);
    }
    refresh_idle(shared, g)
}

/// Sets the look of the window `id` to what `wanted` says, through the window's one selection in std's cascade, made at its first
/// look and kept: a selection of std is there until it is released, so a new one for each change would leave the old look on.
fn style(shared: &Shared, std: &gnoblin::std::Objects, id: &str, wanted: &WhileMatched) -> gnoblin::Result<()> {
    let kept = shared.borrow().selections.get(id).cloned();
    let selection = match kept {
        Some(selection) => selection,
        None => {
            let made = ClientStyle::of_clients(std)?.where_(&StyleQuery {
                id: Some(id.to_owned()),
                ..StyleQuery::default()
            })?;
            shared.borrow_mut().selections.insert(id.to_owned(), made.clone());
            made
        }
    };
    selection.reset()?;
    if let Some(opacity) = wanted.opacity {
        selection.set_opacity(opacity)?;
    }
    if let Some(radius) = wanted.corner_radius {
        selection.set_corner_radius(&CornerRadius {
            all: Some(radius),
            ..CornerRadius::default()
        })?;
    }
    if let Some(background) = &wanted.background {
        selection.set_background(background)?;
    }
    if let Some(border) = &wanted.border {
        selection.set_borders(&[StyleBorder {
            width: border.width,
            color: border.colour.clone(),
            ..StyleBorder::default()
        }])?;
    }
    if let Some(shadow) = &wanted.shadow {
        selection.set_shadows(&[StyleShadow {
            x: shadow.x,
            y: shadow.y,
            blur: shadow.blur,
            spread: shadow.spread,
            color: shadow.colour.clone(),
            ..StyleShadow::default()
        }])?;
    }
    Ok(())
}

/// Puts the tag `frameless` on the window's node, or takes it off, keeping its other tags.
fn tag_frameless(g: &Gnoblin, id: &str, frameless: bool) -> gnoblin::Result<()> {
    let Ok(node) = id.parse::<u64>() else {
        return Ok(());
    };
    let window = g.host().window(NodeId(node))?;
    let mut tags: Vec<String> = match window.get("tags")? {
        NodeValue::Texts(tags) => tags,
        _ => Vec::new(),
    };
    tags.retain(|tag| tag != FRAMELESS_TAG);
    if frameless {
        tags.push(FRAMELESS_TAG.to_owned());
    }
    window.set("tags", NodeValue::Texts(tags))?;
    Ok(())
}

/// A window closed: its selection is emptied and it holds nothing any more.
fn closed(shared: &Shared, g: &Gnoblin, client: &Client) -> gnoblin::Result<()> {
    let Ok(id) = client.id() else {
        return Ok(());
    };
    let selection = {
        let mut state = shared.borrow_mut();
        state.sticky.remove(&id);
        state.focus_order.retain(|held| *held != id);
        state.applied.remove(&id);
        state.selections.remove(&id)
    };
    if let Some(selection) = selection {
        selection.reset()?;
    }
    refresh_idle(shared, g)
}

/// Holds the idle inhibition while a window a rule inhibits for is open, focused or fullscreen, as the rule says.
fn refresh_idle(shared: &Shared, g: &Gnoblin) -> gnoblin::Result<()> {
    let wanting: Vec<(String, IdleInhibit)> = shared
        .borrow()
        .applied
        .iter()
        .filter_map(|(id, applied)| Some((id.clone(), applied.idle_inhibit?)))
        .collect();
    let mut want = false;
    if !wanting.is_empty() {
        let clients = g.clients()?;
        for (id, mode) in wanting {
            let Some(client) = clients.get_by_id(&id)? else {
                continue;
            };
            want |= match mode {
                IdleInhibit::Open => true,
                IdleInhibit::Focused => client.focused()?,
                IdleInhibit::Fullscreen => client.fullscreen()?,
            };
        }
    }
    let held = shared.borrow().inhibitor.is_some();
    if want && !held {
        let inhibitor = g.idle()?.inhibit(IDLE_HOLDER)?;
        shared.borrow_mut().inhibitor = Some(inhibitor);
        g.log("window-rules: the session is kept awake while a rule's window is open, focused or fullscreen");
    } else if !want && held {
        let inhibitor = shared.borrow_mut().inhibitor.take();
        if let Some(inhibitor) = inhibitor {
            inhibitor.release()?;
            g.log("window-rules: the session may idle again");
        }
    }
    Ok(())
}

/// Sticky windows go with the workspace an output shows: when one is shown, the sticky windows of that output move to it.
fn watch_workspaces(shared: &Shared, g: &Gnoblin) -> gnoblin::Result<()> {
    let workspaces = Workspaces::get(&g.objects()?.std()?)?;
    for workspace in workspaces.list()? {
        watch_workspace(shared, &workspace)?;
    }
    let shared = Rc::clone(shared);
    workspaces
        .on_added(move |g, workspace| logged(g, watch_workspace(&shared, &workspace)))?
        .keep();
    Ok(())
}

fn watch_workspace(shared: &Shared, workspace: &Workspace) -> gnoblin::Result<()> {
    let shared = Rc::clone(shared);
    let shown = workspace.clone();
    workspace
        .on_shown(move |g, output| logged(g, bring_sticky(&shared, g, &shown, output)))?
        .keep();
    Ok(())
}

/// Moves the sticky windows of the output `output` to `workspace`, which it shows now.
fn bring_sticky(shared: &Shared, g: &Gnoblin, workspace: &Workspace, output: u64) -> gnoblin::Result<()> {
    let sticky: Vec<String> = shared.borrow().sticky.iter().cloned().collect();
    let clients = g.clients()?;
    for id in sticky {
        let Some(client) = clients.get_by_id(&id)? else {
            continue;
        };
        let on_output = client
            .output()?
            .is_some_and(|shown| shown.id().is_ok_and(|shown| shown == output.to_string()));
        if on_output {
            client.move_to_workspace(workspace)?;
        }
    }
    Ok(())
}

/// The block changed: its rules replace the ones in force.
fn reread(shared: &Shared, g: &Gnoblin, block: &Block) -> gnoblin::Result<()> {
    let rules = read(g, block);
    shared.borrow_mut().rules = rules;
    g.log(&format!(
        "window-rules: read again; rules in force: {}",
        names(&shared.borrow().rules)
    ));
    let again: Vec<Rule> = shared
        .borrow()
        .rules
        .iter()
        .filter(|rule| rule.reapply_on_reload)
        .cloned()
        .collect();
    for client in g.clients()?.to_list()? {
        if !again.is_empty() {
            // Focus is the user's by now: a reload does not move it.
            let (mut on_open, _) = resolve(&again, &facts(&client));
            on_open.focus = None;
            open(g, &client, &on_open, None)?;
        }
        follow(shared, g, &client)?;
    }
    Ok(())
}
