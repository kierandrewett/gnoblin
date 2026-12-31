//! A plugin that stands for a shell's snap assist: it tiles the window that has the keyboard to a share of its work area.
//!
//! `snapper::region WORD` snaps the focused window with `client_state.snap_to_region` and answers what it did. The words, each a
//! share of the work area drawn in by 8 pixels on every side:
//!
//! - `right`: the right half;
//! - `left`: the left half;
//! - `third`: the middle third.
//!
//! `snapper::release` takes the window out of its snap, as `window-state::restore` does.

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientState, LayoutRect, SnapRegion};
use gnoblin::{Client, Fail, Gnoblin, Result as Res, Val};

/// The room each side of a region is drawn in by, in logical pixels.
const ROOM: f64 = 8.0;

/// The region a word names, as its share of the work area: left edge, top edge, width and height.
fn share(word: &str) -> Option<(f64, f64, f64, f64)> {
    match word {
        "right" => Some((0.5, 0.0, 0.5, 1.0)),
        "left" => Some((0.0, 0.0, 0.5, 1.0)),
        "third" => Some((1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0)),
        _ => None,
    }
}

/// The work area of the output that shows `client`, else the one under the pointer.
fn area_of(g: &Gnoblin, client: &Client) -> Res<LayoutRect> {
    let own = client.output()?.map(|output| output.area()).transpose()?.flatten();
    match own {
        Some(area) => Ok(area),
        None => g
            .workspaces()?
            .area()?
            .ok_or_else(|| Fail::err("the window's output has no work area")),
    }
}

#[gnoblin::export("snapper::region")]
fn region(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    let [Val::Text(word)] = args else {
        return Err(Fail::err("snapper::region takes one word: right, left or third"));
    };
    let Some((x, y, width, height)) = share(word) else {
        return Err(Fail::err(format!("snapper::region has no region `{word}`")));
    };
    let Some(client) = g.input()?.primary()?.focused_client()? else {
        return Ok(Val::Text("no window has the keyboard".to_owned()));
    };
    let region = SnapRegion {
        x,
        y,
        width,
        height,
        left: ROOM,
        top: ROOM,
        right: ROOM,
        bottom: ROOM,
    };
    let snapped =
        ClientState::of(&g.objects()?.std()?, &client)?.snap_to_region_with(&region, &area_of(g, &client)?, true)?;
    Ok(Val::Text(if snapped { "snapped" } else { "not snapped" }.to_owned()))
}

#[gnoblin::export("snapper::release")]
fn release(g: &Gnoblin, args: &[Val]) -> Res<Val> {
    if !args.is_empty() {
        return Err(Fail::err("snapper::release takes no arguments"));
    }
    let Some(client) = g.input()?.primary()?.focused_client()? else {
        return Ok(Val::Text("no window has the keyboard".to_owned()));
    };
    let released = ClientState::of(&g.objects()?.std()?, &client)?.unsnap()?;
    Ok(Val::Text(if released { "unsnapped" } else { "not snapped" }.to_owned()))
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> Res<()> {
    g.export(region)?;
    g.export(release)?;
    g.log("snapper: ready");
    Ok(())
}
