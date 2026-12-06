//! Bundled plugin `workspace-switcher`: the session's workspaces and the keys that switch between them.
//!
//! - The workspaces `config.kdl` declares (`workspaces { workspace "main" { name "Main" } }`), in order, else `1` to `4`; each is
//!   floating (`Workspace`, `FloatingLayout`). A workspace of one of those ids that is there already (the session kept it when
//!   the plugin was turned off, or another plugin made it) is adopted as it is: it keeps its name, layout, gaps and windows.
//! - Super+1 to Super+9 show the workspace at that position on the output under the pointer. One that another output shows stays
//!   there and that output takes the keyboard, as in sway. A key past the last workspace does nothing.
//! - Super+Left and Super+Right move focus between strip columns on the display under the pointer; on another layout they do
//!   nothing.
//!
//! To learn from: workspaces declared in `config.kdl`, adopting workspaces that are there already, and a key per workspace.
//!
//! Turn it off with `workspace-switcher false` in `config.kdl`.

use gnoblin::Gnoblin;
use gnoblin::std::prelude::*;
use gnoblin::std::{FloatingLayout, ShowOptions, StripLayout, Workspace, WorkspaceOptions, Workspaces};

/// The workspaces made when the configuration declares none, by id. The first is shown until another is selected.
const DEFAULT_WORKSPACES: [&str; 4] = ["1", "2", "3", "4"];

/// How long showing another workspace slides, in milliseconds.
const SHOW_MS: f64 = 250.0;

/// The workspaces as (id, name), in order: the ones `config.kdl` declares, read from the seat's `workspaces` (one `id:name` item
/// each), or `1` to `4` when it declares none. A declared workspace without a name is named by its id.
fn workspace_list(g: &Gnoblin) -> gnoblin::Result<Vec<(String, String)>> {
    let seat = g.host().node(gnoblin::host::NodeId(g.input()?.primary()?.seat()?));
    let declared = match seat.get("workspaces") {
        Ok(gnoblin::host::Value::Texts(items)) => items,
        _ => Vec::new(),
    };
    if declared.is_empty() {
        return Ok(DEFAULT_WORKSPACES
            .iter()
            .map(|id| ((*id).to_owned(), format!("Workspace {id}")))
            .collect());
    }
    Ok(declared
        .into_iter()
        .map(|item| match item.split_once(':') {
            Some((id, name)) if !name.is_empty() => (id.to_owned(), name.to_owned()),
            Some((id, _)) => (id.to_owned(), id.to_owned()),
            None => (item.clone(), item),
        })
        .collect())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;

    // A handle releases its object when it is dropped, so what the plugin leaves in place (a layout, a workspace) is forgotten:
    // the object then lasts as long as the generation.
    let workspaces = Workspaces::get(&objects)?;
    let existing: Vec<String> = workspaces
        .list()?
        .iter()
        .map(Workspace::id)
        .collect::<gnoblin::Result<_>>()?;
    for (id, name) in workspace_list(g)? {
        if existing.contains(&id) {
            continue;
        }
        let floating = FloatingLayout::new(&objects)?;
        let options = WorkspaceOptions {
            name: Some(name),
            gaps: None,
            layout: Some(floating.as_layout()?),
        };
        let workspace = Workspace::new_with(&objects, &id, options)?;
        workspaces.add(&workspace)?;
        std::mem::forget(floating);
        std::mem::forget(workspace);
    }

    let seat = g.input()?.primary()?;
    for position in 1..=9_usize {
        let library = objects.clone();
        seat.bind_with(
            &format!("Super+{position}"),
            Some(move |_: &Gnoblin, _event| {
                if let Some(target) = Workspaces::get(&library)?.list()?.get(position - 1) {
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
