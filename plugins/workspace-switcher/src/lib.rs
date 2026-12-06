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
//! - Super+Left and Super+Right move focus between strip columns on the display under the pointer; on another layout they do
//!   nothing.
//!
//! To learn from: workspaces declared in a plugin's block of `config.kdl`, adopting workspaces that are there already, and a key
//! per workspace.
//!
//! Turn it off with `workspace-switcher false` in `config.kdl`.

mod config;

use std::sync::{Arc, Mutex, PoisonError};

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::host::LogLevel;
use gnoblin::std::prelude::*;
use gnoblin::std::{
    DwindleLayout, FloatingLayout, Gaps, GridLayout, Layout, MasterStackLayout, MonocleLayout, Objects, ShowOptions,
    StripLayout, Workspace, WorkspaceOptions, Workspaces,
};

use crate::config::{Declared, LayoutKind};

/// How long showing another workspace slides, in milliseconds.
const SHOW_MS: f64 = 250.0;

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
    // The ids the block declares now, in order: what Super+1 to Super+9 reach.
    let ids = Arc::new(Mutex::new(wanted.iter().map(|one| one.id.clone()).collect::<Vec<_>>()));
    let library = objects.clone();
    let saved = Arc::clone(&ids);
    g.on_config(move |g, block| {
        let wanted = declared(g, block);
        *saved.lock().unwrap_or_else(PoisonError::into_inner) = wanted.iter().map(|one| one.id.clone()).collect();
        if let Err(error) = make(&library, &wanted, true) {
            g.host().log_at(LogLevel::Warn, &format!("workspace-switcher: {error}"));
        }
    })?;
    let seat = g.input()?.primary()?;
    for position in 1..=9_usize {
        let library = objects.clone();
        let ids = Arc::clone(&ids);
        seat.bind_with(
            &format!("Super+{position}"),
            Some(move |_: &Gnoblin, _event| {
                let Some(id) = ids
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(position - 1)
                    .cloned()
                else {
                    return Ok(true);
                };
                let list = Workspaces::get(&library)?.list()?;
                if let Some(target) = list
                    .iter()
                    .find(|workspace| workspace.id().is_ok_and(|known| known == id))
                {
                    target.show_with(&ShowOptions {
                        duration: SHOW_MS,
                        progress: 0.0,
                        output: None,
                    })?;
                }
                Ok(true)
            }),
            None,
        )?;
    }

    for (key, right) in [("Super+Left", false), ("Super+Right", true)] {
        let library = objects.clone();
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                let layout = g
                    .input()?
                    .primary()?
                    .active_display()?
                    .and_then(|display| display.viewport().ok().flatten())
                    .and_then(|viewport| viewport.content().ok().flatten())
                    .and_then(|content| content.layout().ok().flatten());
                let Some(layout) = layout else {
                    return Ok(true);
                };
                if let Some(strip) = StripLayout::downcast(&library, &layout)? {
                    if right {
                        strip.focus_right()?;
                    } else {
                        strip.focus_left()?;
                    }
                }
                Ok(true)
            }),
            None,
        )?;
    }
    Ok(())
}
