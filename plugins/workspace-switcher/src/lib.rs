//! Bundled plugin `workspace-switcher`: the session's workspaces and the keys that switch between them.
//!
//! - The workspaces its block of `config.kdl` declares (`workspace-switcher { workspace "web" { name "Web" } }`), in order; with
//!   no block it declares none, and the session has no workspace a client or a key can name. Each `workspace` sets its `name`,
//!   its `layout` (`floating`, the default, `strip`, `master-stack`, `grid`, `monocle` or `dwindle`), its `inner-gap` and
//!   `outer-gap` and the `output` that shows it when the plugin starts. A workspace
//!   of one of those ids that is there already (the session kept it when the plugin was turned off, or another plugin made it) is
//!   adopted as it is: it keeps its name, layout, gaps and windows. A saved change makes the workspaces the block declares now and
//!   gives every declared one the name, layout and gaps it says; a workspace the block no longer declares stays.
//! - Super+1 to Super+9 show the declared workspace at that position on the output under the pointer. One that another output
//!   shows stays there and that output takes the keyboard, as in sway. A key past the last declared workspace does nothing.
//! - It exports functions a `call` shortcut binds to keys: `workspace-switcher::next` and `::previous` show the declared workspace
//!   after or before the one the output under the pointer shows, `::go-to N` the Nth; `::move-to N`, `::move-next` and
//!   `::move-previous` move the window that has the keyboard to a declared workspace (with a last argument `"follow"`, that
//!   workspace is shown and the window keeps the keyboard); `::focus-left` and `::focus-right` move the focus between strip
//!   columns on the display under the pointer (on another layout they do nothing). None wraps round past either end.
//!
//! To learn from: workspaces declared in a plugin's block of `config.kdl`, adopting workspaces that are there already, a key per
//! workspace, and functions exported for shortcuts.
//!
//! Turn it off with `workspace-switcher false` in `config.kdl`.

mod config;

use std::sync::{Mutex, PoisonError};

use gnoblin::config::Block;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{
    DwindleLayout, FloatingLayout, Gaps, GridLayout, Layout, MasterStackLayout, MonocleLayout, Objects, ShowOptions,
    StripLayout, Workspace, WorkspaceOptions, Workspaces,
};
use gnoblin::{Client, Fail, Gnoblin, LogLevel, Val};

use crate::config::{Declared, LayoutKind};

/// How long showing another workspace slides, in milliseconds.
const SHOW_MS: f64 = 250.0;

/// The ids the block declares now, in order: what Super+1 to Super+9 and the exports reach.
static DECLARED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The ids [`DECLARED`] holds.
fn declared_ids() -> Vec<String> {
    DECLARED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Remembers the ids of `wanted` as the declared ones.
fn remember(wanted: &[Declared]) {
    *DECLARED.lock().unwrap_or_else(PoisonError::into_inner) = wanted.iter().map(|one| one.id.clone()).collect();
}

/// The workspaces `block` declares, its mistakes reported. None when it declares none: there is no default list.
fn declared(g: &Gnoblin, block: &Block) -> Vec<Declared> {
    let (declared, problems) = config::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    declared
}

/// A new layout of `kind`. The workspace that takes it holds it from then on.
fn layout(objects: &Objects, kind: LayoutKind) -> gnoblin::Result<Layout> {
    match kind {
        LayoutKind::Floating => FloatingLayout::new(objects)?.as_layout(),
        LayoutKind::Strip => StripLayout::new(objects)?.as_layout(),
        LayoutKind::MasterStack => MasterStackLayout::new(objects)?.as_layout(),
        LayoutKind::Grid => GridLayout::new(objects)?.as_layout(),
        LayoutKind::Monocle => MonocleLayout::new(objects)?.as_layout(),
        LayoutKind::Dwindle => DwindleLayout::new(objects)?.as_layout(),
    }
}

/// The gaps `wanted` says, the ones `workspace` has now filling in a side it leaves out. `None` when it says neither.
fn gaps(wanted: &Declared, workspace: Option<&Workspace>) -> gnoblin::Result<Option<Gaps>> {
    if wanted.inner_gap.is_none() && wanted.outer_gap.is_none() {
        return Ok(None);
    }
    let now = match workspace {
        Some(workspace) => workspace.gaps()?,
        None => None,
    }
    .unwrap_or(Gaps { inner: 0.0, outer: 0.0 });
    Ok(Some(Gaps {
        inner: wanted.inner_gap.unwrap_or(now.inner),
        outer: wanted.outer_gap.unwrap_or(now.outer),
    }))
}

/// Makes each workspace of `wanted` that is not there yet. With `restyle`, a declared workspace that is there already takes the
/// name, layout and gaps the block gives it; without, it is adopted as it is.
fn make(objects: &Objects, wanted: &[Declared], restyle: bool) -> gnoblin::Result<()> {
    // A handle releases its object when it is dropped, so what the plugin leaves in place (a layout, a workspace) is forgotten:
    // the object then lasts as long as the generation.
    let workspaces = Workspaces::get(objects)?;
    let existing = workspaces.list()?;
    for declared in wanted {
        let found = existing
            .iter()
            .find(|workspace| workspace.id().is_ok_and(|id| id == declared.id));
        match found {
            Some(workspace) if restyle => {
                workspace.set_name(&declared.name)?;
                let layout = layout(objects, declared.layout)?;
                workspace.set_layout(&layout)?;
                std::mem::forget(layout);
                if let Some(gaps) = gaps(declared, Some(workspace))? {
                    workspace.set_gaps(&gaps)?;
                }
            }
            Some(_) => {}
            None => {
                let layout = layout(objects, declared.layout)?;
                let options = WorkspaceOptions {
                    name: Some(declared.name.clone()),
                    gaps: gaps(declared, None)?,
                    layout: Some(layout.clone()),
                };
                let workspace = Workspace::new_with(objects, &declared.id, options)?;
                workspaces.add(&workspace)?;
                std::mem::forget(layout);
                std::mem::forget(workspace);
            }
        }
    }
    Ok(())
}

/// Shows each workspace of `wanted` that names an `output` on that output, at once. An output that is not connected is logged.
fn place(g: &Gnoblin, objects: &Objects, wanted: &[Declared]) -> gnoblin::Result<()> {
    let outputs = g.outputs()?.to_list()?;
    let workspaces = Workspaces::get(objects)?.list()?;
    for declared in wanted {
        let Some(name) = &declared.output else {
            continue;
        };
        let output = outputs
            .iter()
            .find(|output| output.name().is_ok_and(|output| &output == name));
        let Some(output) = output else {
            g.host().log_at(
                LogLevel::Warn,
                &format!(
                    "workspace-switcher: there is no output `{name}` to show the workspace `{}` on",
                    declared.id
                ),
            );
            continue;
        };
        let Ok(id) = output.id()?.parse::<u64>() else {
            continue;
        };
        if let Some(workspace) = workspaces
            .iter()
            .find(|workspace| workspace.id().is_ok_and(|id| id == declared.id))
        {
            workspace.show_with(&ShowOptions {
                duration: 0.0,
                progress: 0.0,
                output: Some(id),
            })?;
        }
    }
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let wanted = declared(g, &g.config()?);
    make(&objects, &wanted, false)?;
    place(g, &objects, &wanted)?;
    remember(&wanted);
    let library = objects.clone();
    g.on_config(move |g, block| {
        let wanted = declared(g, block);
        remember(&wanted);
        if let Err(error) = make(&library, &wanted, true) {
            g.host().log_at(LogLevel::Warn, &format!("workspace-switcher: {error}"));
        }
    })?;
    let seat = g.input()?.primary()?;
    for position in 1..=9_usize {
        seat.bind_with(
            &format!("Super+{position}"),
            Some(move |g: &Gnoblin, _event| {
                if let Some(target) = declared_at(g, position)? {
                    slide_to(&target)?;
                }
                Ok(true)
            }),
            None,
        )?;
    }
    for export in [
        next,
        previous,
        go_to,
        move_to,
        move_next,
        move_previous,
        focus_left,
        focus_right,
    ] {
        g.export(export)?;
    }
    Ok(())
}

/// The declared workspace at `position` (from 1), when there is one.
fn declared_at(g: &Gnoblin, position: usize) -> gnoblin::Result<Option<Workspace>> {
    let Some(id) = position
        .checked_sub(1)
        .and_then(|index| declared_ids().get(index).cloned())
    else {
        return Ok(None);
    };
    Workspaces::get(&g.objects()?.std()?)?.by_id(&id)
}

/// The declared workspace `step` places after (or, negative, before) `from` in the block's order. None past either end, or when
/// `from` is not declared.
fn declared_beside(g: &Gnoblin, from: &Workspace, step: isize) -> gnoblin::Result<Option<Workspace>> {
    let ids = declared_ids();
    let from = from.id()?;
    let Some(index) = ids.iter().position(|id| *id == from) else {
        return Ok(None);
    };
    match index.checked_add_signed(step) {
        Some(position) if position < ids.len() => declared_at(g, position + 1),
        _ => Ok(None),
    }
}

/// Shows `target`, sliding, on the output under the pointer (or the output that shows it already, which takes the keyboard).
fn slide_to(target: &Workspace) -> gnoblin::Result<()> {
    target.show_with(&ShowOptions {
        duration: SHOW_MS,
        progress: 0.0,
        output: None,
    })
}

/// The workspace the display under the pointer shows.
fn shown_here(g: &Gnoblin) -> gnoblin::Result<Option<Workspace>> {
    let Some(display) = g.input()?.primary()?.active_display()? else {
        return Ok(None);
    };
    let Some(viewport) = display.viewport()? else {
        return Ok(None);
    };
    viewport.content()
}

/// Shows the declared workspace `step` from the one the output under the pointer shows.
fn show_beside(g: &Gnoblin, step: isize) -> gnoblin::Result<Val> {
    let Some(here) = shown_here(g)? else {
        return Ok(Val::Text("the output under the pointer shows no workspace".to_owned()));
    };
    match declared_beside(g, &here, step)? {
        Some(target) => {
            slide_to(&target)?;
            Ok(Val::Text(format!("showing {}", target.id()?)))
        }
        None => Ok(Val::Text(format!(
            "no declared workspace {} {}",
            if step > 0 { "after" } else { "before" },
            here.id()?
        ))),
    }
}

/// Reads the 1-based position of a declared workspace from `arg`.
fn position_of(name: &str, arg: Option<&Val>) -> gnoblin::Result<usize> {
    let position = match arg {
        Some(Val::Int(n)) => usize::try_from(*n).ok(),
        Some(Val::Uint(n)) => usize::try_from(*n).ok(),
        _ => None,
    };
    position
        .filter(|position| *position >= 1)
        .ok_or_else(|| Fail::err(format!("{name} takes the position of a declared workspace, from 1")))
}

/// Whether `args` is empty or the one word `follow`.
fn follows(name: &str, args: &[Val]) -> gnoblin::Result<bool> {
    match args {
        [] => Ok(false),
        [Val::Text(word)] if word == "follow" => Ok(true),
        _ => Err(Fail::err(format!(
            "{name} takes nothing more than the word \"follow\" after its other arguments"
        ))),
    }
}

/// Refuses arguments for an export that takes none.
fn no_arguments(name: &str, args: &[Val]) -> gnoblin::Result<()> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(Fail::err(format!(
            "{name} takes no arguments; it was given {}",
            args.len()
        )))
    }
}

/// Moves the window that has the keyboard to the workspace `pick` chooses from the one it is on; with `follow`, shows that
/// workspace and gives the window the keyboard.
fn move_focused(
    g: &Gnoblin,
    follow: bool,
    pick: impl FnOnce(&Gnoblin, Option<&Workspace>) -> gnoblin::Result<Option<Workspace>>,
) -> gnoblin::Result<Val> {
    let Some(client): Option<Client> = g.input()?.primary()?.focused_client()? else {
        return Ok(Val::Text("no window has the keyboard".to_owned()));
    };
    let from = client.workspace()?;
    let Some(target) = pick(g, from.as_ref())? else {
        return Ok(Val::Text("there is no such declared workspace".to_owned()));
    };
    // Following, the workspace is shown first: the window then moves onto a workspace that shows, where it can take the keyboard.
    if follow {
        slide_to(&target)?;
    }
    if !client.move_to_workspace(&target)? {
        return Ok(Val::Text(format!(
            "the window stays: it cannot move to {}",
            target.id()?
        )));
    }
    if follow {
        client.focus()?;
        return Ok(Val::Text(format!("moved to {} and showing it", target.id()?)));
    }
    Ok(Val::Text(format!("moved to {}", target.id()?)))
}

/// Moves the focus one strip column left or right on the display under the pointer; nothing on another layout.
fn focus_column(g: &Gnoblin, right: bool) -> gnoblin::Result<Val> {
    let objects = g.objects()?.std()?;
    let layout = shown_here(g)?
        .map(|workspace| workspace.layout())
        .transpose()?
        .flatten();
    let Some(strip) = layout
        .map(|layout| StripLayout::downcast(&objects, &layout))
        .transpose()?
        .flatten()
    else {
        return Ok(Val::Text("the workspace under the pointer is not a strip".to_owned()));
    };
    if right {
        strip.focus_right()?;
    } else {
        strip.focus_left()?;
    }
    Ok(Val::Text("focused the next column".to_owned()))
}

#[gnoblin::export("workspace-switcher::next")]
fn next(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("workspace-switcher::next", args)?;
    show_beside(g, 1)
}

#[gnoblin::export("workspace-switcher::previous")]
fn previous(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("workspace-switcher::previous", args)?;
    show_beside(g, -1)
}

#[gnoblin::export("workspace-switcher::go-to")]
fn go_to(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    const NAME: &str = "workspace-switcher::go-to";
    let position = position_of(NAME, args.first())?;
    no_arguments(NAME, &args[1..])?;
    match declared_at(g, position)? {
        Some(target) => {
            slide_to(&target)?;
            Ok(Val::Text(format!("showing {}", target.id()?)))
        }
        None => Ok(Val::Text(format!("no workspace is declared at {position}"))),
    }
}

#[gnoblin::export("workspace-switcher::move-to")]
fn move_to(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    const NAME: &str = "workspace-switcher::move-to";
    let position = position_of(NAME, args.first())?;
    let follow = follows(NAME, &args[1..])?;
    move_focused(g, follow, |g, _| declared_at(g, position))
}

#[gnoblin::export("workspace-switcher::move-next")]
fn move_next(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    let follow = follows("workspace-switcher::move-next", args)?;
    move_focused(g, follow, |g, from| match from {
        Some(from) => declared_beside(g, from, 1),
        None => Ok(None),
    })
}

#[gnoblin::export("workspace-switcher::move-previous")]
fn move_previous(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    let follow = follows("workspace-switcher::move-previous", args)?;
    move_focused(g, follow, |g, from| match from {
        Some(from) => declared_beside(g, from, -1),
        None => Ok(None),
    })
}

#[gnoblin::export("workspace-switcher::focus-left")]
fn focus_left(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("workspace-switcher::focus-left", args)?;
    focus_column(g, false)
}

#[gnoblin::export("workspace-switcher::focus-right")]
fn focus_right(g: &Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    no_arguments("workspace-switcher::focus-right", args)?;
    focus_column(g, true)
}
