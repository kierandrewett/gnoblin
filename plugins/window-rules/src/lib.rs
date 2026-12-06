//! Bundled plugin `window-rules`: the `window-rules` block of `config.kdl`. Each `rule` matches windows (app id, title, X11 class
//! and instance, kind, Xwayland, parent, workspace, output) and says how they open and how they look.
//!
//! - What a window gets when it opens (float or tile, size, position, centre, workspace, output, focus, fullscreen, maximised) is
//!   applied once, when it first maps, and never again: a title that changes later cannot move a window the user moved.
//! - What a window has while it matches (keep above, sticky, no frame, idle inhibition, opacity and the look) follows the window:
//!   a title or app id that changes into or out of a rule's match turns it on or off.
//! - The block is read with the session's reader, so a mistake is logged with its file and line, and a rule with a mistake is left
//!   out. A saved change applies within a second: what windows have while they match is worked out again for every window; what
//!   they get when they open applies to windows opened after it, and again to the open ones only for a rule that says
//!   `reapply-on-reload true`.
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
use gnoblin::host::{LogLevel, NodeId, Value as NodeValue};
use gnoblin::std::prelude::*;
use gnoblin::std::{
    Border as StyleBorder, ClientStyle, CornerRadius, LayoutRect, Shadow as StyleShadow, StyleQuery, WindowState,
    Workspace, Workspaces,
};
use gnoblin::{Client, IdleInhibitor};

use config::Stamp;
use rules::{Facts, IdleInhibit, OnOpen, Rule, WhileMatched, resolve};

/// The node tag that asks the frame plugin to leave a window bare.
const FRAMELESS_TAG: &str = "frameless";
/// How often the files of the block are looked at for a change, in milliseconds.
const RELOAD_POLL_MS: u32 = 1000;
/// Who holds the idle inhibition, as the session lists it.
const IDLE_HOLDER: &str = "window-rules";

struct State {
    g: Gnoblin,
    rules: Vec<Rule>,
    stamp: Stamp,
    /// What each open window, by id, was last given of [`WhileMatched`].
    applied: HashMap<String, WhileMatched>,
    /// The windows a rule makes sticky.
    sticky: HashSet<String>,
    /// The window that had the keyboard last, for a window that opens without taking it.
    focused: Option<String>,
    inhibitor: Option<IdleInhibitor>,
}

type Shared = Rc<RefCell<State>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let reading = config::load();
    report(g, &reading.errors);
    let shared: Shared = Rc::new(RefCell::new(State {
        g: g.clone(),
        rules: reading.rules.unwrap_or_default(),
        stamp: reading.stamp,
        applied: HashMap::new(),
        sticky: HashSet::new(),
        focused: None,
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
            if focused {
                shared.borrow_mut().focused = client.id().ok();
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
        g.host().every(RELOAD_POLL_MS, move |_| poll(&shared))?;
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

/// Logs every mistake of the block, with its place.
fn report(g: &Gnoblin, errors: &[String]) {
    for error in errors {
        g.host().log_at(LogLevel::CoreError, &format!("window-rules: {error}"));
    }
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
    Facts {
        app_id: client.app_id().unwrap_or_default(),
        title: client.title().unwrap_or_default(),
        class: client.x11_class().unwrap_or_default(),
        instance: client.x11_instance().unwrap_or_default(),
        kind: client.kind().unwrap_or_default(),
        xwayland: client.xwayland().unwrap_or(false),
        parent_app_id: client
            .parent_window()
            .ok()
            .flatten()
            .and_then(|parent| parent.app_id().ok()),
        workspace: client
            .workspace()
            .ok()
            .flatten()
            .and_then(|workspace| workspace.id().ok()),
        output: client.output().ok().flatten().and_then(|output| output.name().ok()),
    }
}

/// A window mapped: what it gets when it opens, then what it has while it matches.
fn opened(shared: &Shared, g: &Gnoblin, client: &Client) -> gnoblin::Result<()> {
    if !client.alive()? {
        return Ok(());
    }
    let (on_open, _) = resolve(&shared.borrow().rules, &facts(client));
    let before = shared.borrow().focused.clone();
    open(g, client, &on_open, before.as_deref())?;
    follow(shared, g, client)?;
    // A new window maps over every other; the windows a rule keeps above go back over it.
    let id = client.id()?;
    let above: Vec<String> = shared
        .borrow()
        .applied
        .iter()
        .filter(|(other, applied)| **other != id && applied.keep_above == Some(true))
        .map(|(other, _)| other.clone())
        .collect();
    if !above.is_empty() {
        let window_state = WindowState::get(&g.objects()?.std()?)?;
        let clients = g.clients()?;
        for other in above {
            if let Some(other) = clients.get_by_id(&other)? {
                window_state.raise(&other)?;
            }
        }
    }
    Ok(())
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
        place(client, on_open)?;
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
        // The window that had the keyboard before keeps it. With none, the new window keeps it: there is nobody to give it to.
        Some(false) if client.focused()? => {
            let earlier = before.and_then(|id| g.clients().ok()?.get_by_id(id).ok().flatten());
            if let Some(earlier) = earlier.filter(|earlier| earlier.alive().unwrap_or(false)) {
                earlier.focus()?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Floats the window at the size and place its rules give, on the work area of its output.
fn place(client: &Client, on_open: &OnOpen) -> gnoblin::Result<()> {
    let Some(area) = client.output()?.map(|output| output.area()).transpose()?.flatten() else {
        return Ok(());
    };
    let (width, height) = match on_open.size {
        Some((width, height)) => (width.resolve(area.width), height.resolve(area.height)),
        None => (client.width()?, client.height()?),
    };
    let (x, y) = if on_open.centre == Some(true) {
        (
            area.x + (area.width - width) / 2.0,
            area.y + (area.height - height) / 2.0,
        )
    } else if let Some((x, y)) = on_open.position {
        (area.x + x.resolve(area.width), area.y + y.resolve(area.height))
    } else {
        (client.x()?, client.y()?)
    };
    if on_open.floating.is_none() {
        client.set_floating(true)?;
    }
    client.set_floating_bounds_with(&LayoutRect {
        x: x.round(),
        y: y.round(),
        width: width.round(),
        height: height.round(),
    })?;
    Ok(())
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
    let above = wanted.keep_above == Some(true);
    if above != (had.keep_above == Some(true)) {
        client.set_keep_above(above)?;
        if above {
            WindowState::get(&std)?.raise(client)?;
        }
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
            style(&std, &id, &wanted)?;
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

/// Sets the look of the window `id` to what `wanted` says, through one selection of the window in std's cascade.
fn style(std: &gnoblin::std::Objects, id: &str, wanted: &WhileMatched) -> gnoblin::Result<()> {
    let selection = ClientStyle::of_clients(std)?.where_(&StyleQuery {
        id: Some(id.to_owned()),
        ..StyleQuery::default()
    })?;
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
    let had = {
        let mut state = shared.borrow_mut();
        state.sticky.remove(&id);
        state.applied.remove(&id)
    };
    if had.is_some_and(|had| had.styles()) {
        let std = g.objects()?.std()?;
        style(&std, &id, &WhileMatched::default())?;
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

/// Reads the block again when one of its files changed.
fn poll(shared: &Shared) -> gnoblin::Result<()> {
    let now = shared.borrow().stamp.again();
    if now == shared.borrow().stamp {
        return Ok(());
    }
    let g = shared.borrow().g.clone();
    let reading = config::load();
    report(&g, &reading.errors);
    {
        let mut state = shared.borrow_mut();
        state.stamp = reading.stamp;
        if let Some(rules) = reading.rules {
            state.rules = rules;
        }
    }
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
            open(&g, &client, &on_open, None)?;
        }
        follow(shared, &g, &client)?;
    }
    Ok(())
}
