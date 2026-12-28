//! `client_collection` and `client_state`: a live list of clients, and what the library remembers about one client.
//!
//! A collection is a name for one of the library's own (`collection.rs`): a workspace's clients, which the plugin changes, the list of every
//! client, or a selection of one (`where`), which follows its parent as clients come, go and change. A client is the core's `Client`. What the
//! TypeScript library kept as properties of its `Client` (`frameInset`, `minSize`, `maxSize`, `floatingBounds`, the snap record of
//! `gnoblin/std/snap`, `moveToWorkspace`) is the library's record here (`plugin_state.rs`), which this module calls property by
//! property, so a plugin of any language reads and writes the one, and the library's refit of a window to a new work area honours it.

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{ErrorCode, Fail, Res, Val};

use super::values::{checked_rect, client_val, clients_val, member_val, rect_of, rect_val, wire_of};
use super::workspaces::{WorkspaceRef, workspace_val};
use super::{edit, look};
use crate::collection::{Source, Want};
use crate::floating::Inset;
use crate::generation::{Kind, held, hold};
use crate::object::client::client_node;
use crate::object::record::{field, number_field, record};
use crate::plugin_state::{ClientProps, Region, Snap, Tiling};
use crate::state::{Id, NodeId};

/// What a `client_collection` holds: where its members are.
struct CollectionRef {
    ctx: GnoblinCtx,
    id: Id,
}

/// The object of the collection `id`: the one a plugin has, or a new one.
pub(super) fn collection_val(cx: &mut Cx<'_>, id: Id) -> Res<Val> {
    let ctx = cx.ctx();
    let found = held(ctx, Kind::Collection, id);
    if let Some(obj) = found
        && cx.class_of(obj).is_ok()
    {
        return cx.handout(obj);
    }
    let obj = cx.spawn("client_collection", CollectionRef { ctx, id })?;
    hold(ctx, Kind::Collection, id, obj);
    cx.handout(obj)
}

/// The members of a collection of clients as numbers.
fn members(held: &CollectionRef) -> Res<Vec<NodeId>> {
    look(held.ctx, |st| {
        if st.colls.contains_key(&held.id) {
            Ok(st.items(held.id))
        } else {
            Err(crate::error::Fail::stale(format!(
                "collection {} does not exist",
                held.id
            )))
        }
    })
}

/// The terms of a `client_query`, in the order of its fields, each a key and what it must equal.
fn terms_of(value: &Val) -> Res<Vec<(String, Want)>> {
    let fields = value.record()?;
    let mut terms = Vec::new();
    for (at, key, text) in [
        (0, "app_id", true),
        (1, "title", true),
        (2, "workspace", true),
        (3, "focused", false),
        (4, "fullscreen", false),
        (5, "maximised", false),
        (6, "minimised", false),
    ] {
        if let Some(wanted) = field(fields, at) {
            terms.push((
                key.to_owned(),
                if text {
                    Want::Text(wanted.text()?.to_owned())
                } else {
                    Want::Bool(wanted.bool()?)
                },
            ));
        }
    }
    Ok(terms)
}

/// The workspace a mutable collection belongs to.
fn workspace_of(held: &CollectionRef) -> Res<Id> {
    look(held.ctx, |st| {
        let coll = st
            .colls
            .get(&held.id)
            .ok_or_else(|| crate::error::Fail::stale(format!("collection {} does not exist", held.id)))?;
        match coll.source {
            Some(Source::WorkspaceClients(workspace)) => Ok(workspace),
            Some(_) => Err(crate::error::Fail::refused(
                ErrorCode::ReadOnly,
                "this collection's membership cannot be changed: it is the list of every client",
            )),
            None => Err(crate::error::Fail::refused(
                ErrorCode::ReadOnly,
                "this collection is a selection: its membership follows its parent's",
            )),
        }
    })
}

fn register_collection(builder: &mut Builder) {
    let _ = builder
        .class::<CollectionRef>("client_collection")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a collection of clients is the clients of a workspace, every client, or a selection: ask for one with \
                 `workspace.clients`, `all` or `where`",
            ))
        })
        .get("style", |held, cx| crate::style::objects::collection_style(cx, held.id))
        .get("length", |held, _| {
            members(held).map(|list| Val::Uint(list.len() as u64))
        })
        .get("members", |held, cx| {
            let list = clients_val(held.ctx, members(held)?)?;
            cx.hand_out(&list)?;
            Ok(list)
        })
        .method("contains", |held, _, args| {
            let client = client_node(held.ctx, "contains", &args[0])?;
            members(held).map(|list| Val::Bool(list.contains(&client)))
        })
        .method("where", |held, cx, args| {
            let terms = terms_of(&args[0])?;
            let view = edit(held.ctx, |st| st.make_view(held.id, terms))?;
            collection_val(cx, view)
        })
        .method("add", |held, _, args| {
            let workspace = workspace_of(held)?;
            let client = client_node(held.ctx, "add", &args[0])?;
            edit(held.ctx, |st| st.transfer_client(workspace, client))?;
            Ok(Val::None)
        })
        .method("remove", |held, _, args| {
            let workspace = workspace_of(held)?;
            let client = client_node(held.ctx, "remove", &args[0])?;
            edit(held.ctx, |st| Ok(st.detach_client(workspace, client))).map(Val::Bool)
        })
        .method("clear", |held, _, _| {
            let workspace = workspace_of(held)?;
            edit(held.ctx, |st| {
                st.clear_clients(workspace);
                Ok(())
            })?;
            Ok(Val::None)
        })
        .method("swap", |held, _, args| {
            let workspace = workspace_of(held)?;
            let (a, b) = (
                client_node(held.ctx, "swap", &args[0])?,
                client_node(held.ctx, "swap", &args[1])?,
            );
            edit(held.ctx, |st| st.swap_clients(workspace, a, b))?;
            Ok(Val::None)
        })
        .replay("added", |cx| {
            let me = cx.me();
            let Ok((ctx, id)) = cx.with_state(me, |held: &mut CollectionRef| (held.ctx, held.id)) else {
                return Vec::new();
            };
            // A selection remembers which members its listeners heard of, so a member that stops matching is announced as removed.
            edit(ctx, |st| {
                st.track(id);
                Ok(st.items(id))
            })
            .map(|list| {
                list.into_iter()
                    .filter_map(|client| client_val(ctx, client).ok())
                    .map(|client| vec![client])
                    .collect()
            })
            .unwrap_or_default()
        })
        .replay("removed", |cx| {
            let me = cx.me();
            if let Ok((ctx, id)) = cx.with_state(me, |held: &mut CollectionRef| (held.ctx, held.id)) {
                let _ = edit(ctx, |st| {
                    st.track(id);
                    Ok(())
                });
            }
            Vec::new()
        })
        .function("all", |cx, _| {
            let root = look(cx.ctx(), |st| Ok(st.roots[0]))?;
            collection_val(cx, root)
        });
}

// ---- client_state ---------------------------------------------------------------------------------------------------------------

/// What a `client_state` holds: the client it is about.
struct ClientRef {
    ctx: GnoblinCtx,
    node: NodeId,
}

/// What the plugin says about the client: a copy of its [`ClientProps`], so nothing is borrowed while the value is built.
fn state_of(held: &ClientRef) -> Res<ClientProps> {
    look(held.ctx, |st| st.client_state(held.node).copied())
}

/// Changes what the plugin says about the client: `change` is one setter of its [`ClientProps`], which validates the value and tells the
/// workspace what the write asks of it.
fn write(held: &ClientRef, change: impl FnOnce(&mut ClientProps) -> crate::error::Res<()>) -> Res<()> {
    edit(held.ctx, |st| st.write_client_state(held.node, change))
}

fn size_val(width: f64, height: f64) -> Val {
    record(vec![Val::Double(width), Val::Double(height)])
}

/// A size limit as a value: none when there is none.
fn limit_val(limit: Option<(f64, f64)>) -> Val {
    limit.map_or(Val::None, |(width, height)| size_val(width, height))
}

/// The width and height of a `size_limit` value: finite numbers.
fn size_of(value: &Val) -> Res<(f64, f64)> {
    let fields = value.record()?;
    let width = number_field(fields, 0, f64::NAN)?;
    let height = number_field(fields, 1, f64::NAN)?;
    if !width.is_finite() || !height.is_finite() {
        return Err(Fail::type_error("a size limit is two finite numbers"));
    }
    Ok((width, height))
}

/// The size limit a value says: none for none.
fn limit_of(value: &Val) -> Res<Option<(f64, f64)>> {
    (!value.is_none()).then(|| size_of(value)).transpose()
}

fn register_state(builder: &mut Builder) {
    let _ = builder
        .class::<ClientRef>("client_state")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "the state of a client is the one `of` gives for its node",
            ))
        })
        .get("node", |held, cx| {
            let client = client_val(held.ctx, held.node)?;
            cx.hand_out(&client)?;
            Ok(client)
        })
        .get("workspace", |held, cx| {
            let workspace = look(held.ctx, |st| st.known_client(held.node).map(|rec| rec.workspace))?;
            match workspace {
                Some(workspace) => workspace_val(cx, workspace),
                None => Ok(Val::None),
            }
        })
        .get("floating", |held, _| floating_of(held))
        .set("floating", |held, _, value| set_floating(held, &value))
        .get("inset", |held, _| {
            let inset = state_of(held)?.inset();
            Ok(record(vec![
                Val::Double(inset.top),
                Val::Double(inset.right),
                Val::Double(inset.bottom),
                Val::Double(inset.left),
            ]))
        })
        .set("inset", |held, _, value| {
            let fields = value.record()?;
            let inset = Inset {
                top: number_field(fields, 0, 0.0)?,
                right: number_field(fields, 1, 0.0)?,
                bottom: number_field(fields, 2, 0.0)?,
                left: number_field(fields, 3, 0.0)?,
            };
            write(held, |state| state.set_inset(inset, held.ctx))
        })
        .get("min_size", |held, _| Ok(limit_val(state_of(held)?.min())))
        .set("min_size", |held, _, value| {
            let size = limit_of(&value)?;
            write(held, |state| state.set_min(size))
        })
        .get("max_size", |held, _| Ok(limit_val(state_of(held)?.max())))
        .set("max_size", |held, _, value| {
            let size = limit_of(&value)?;
            write(held, |state| state.set_max(size))
        })
        .get("floating_bounds", |held, _| floating_bounds_of(held))
        .set("floating_bounds", |held, _, value| set_floating_bounds(held, &value))
        .get("snap", |held, _| {
            Ok(state_of(held)?.snap().map_or(Val::None, |snap| {
                record(vec![
                    member_val(snap.zone.saturating_sub(1)),
                    rect_val(&snap.floating),
                    snap.region.as_ref().map_or(Val::None, region_val),
                ])
            }))
        })
        .method("move_to_workspace", |held, cx, args| {
            let workspace = cx.with_state(args[0].object()?, |target: &mut WorkspaceRef| target.id())?;
            edit(held.ctx, |st| st.move_client_to(held.node, workspace)).map(Val::Bool)
        })
        .method("snap_to", |held, _, args| {
            let zone = wire_of(&args[0])? + 1;
            let area = checked_rect(&args[1], "the area")?;
            let edge_tiling = if args[2].is_none() { true } else { args[2].bool()? };
            let rt = crate::runtime::runtime_for(held.ctx)?;
            crate::policy::tile_client(&rt, held.node, Tiling::Zone(zone), &area, edge_tiling).map(Val::Bool)
        })
        .method("snap_to_region", |held, _, args| {
            let region = region_of(&args[0])?;
            let area = checked_rect(&args[1], "the area")?;
            let edge_tiling = if args[2].is_none() { true } else { args[2].bool()? };
            let rt = crate::runtime::runtime_for(held.ctx)?;
            crate::policy::tile_client(&rt, held.node, Tiling::Region(region), &area, edge_tiling).map(Val::Bool)
        })
        .method("unsnap", |held, _, _| {
            edit(held.ctx, |st| st.unsnap_known(held.node, false)).map(Val::Bool)
        })
        .method("forget_snap", |held, _, _| {
            edit(held.ctx, |st| st.unsnap_known(held.node, true)).map(Val::Bool)
        })
        .function("of", |cx, args| {
            let ctx = cx.ctx();
            let node = client_node(ctx, "of", &args[0])?;
            look(ctx, |st| st.known_client(node).map(|_| ()))?;
            let obj = cx.spawn("client_state", ClientRef { ctx, node })?;
            cx.handout(obj)
        });
}

/// A `snap_region` as a value.
fn region_val(region: &Region) -> Val {
    record(vec![
        Val::Double(region.x),
        Val::Double(region.y),
        Val::Double(region.width),
        Val::Double(region.height),
        Val::Double(region.left),
        Val::Double(region.top),
        Val::Double(region.right),
        Val::Double(region.bottom),
    ])
}

/// The region of a `snap_region` value: shares of the area that lie inside it, and rooms of at least 0.
fn region_of(value: &Val) -> Res<Region> {
    let fields = value.record()?;
    let region = Region {
        x: number_field(fields, 0, 0.0)?,
        y: number_field(fields, 1, 0.0)?,
        width: number_field(fields, 2, 0.0)?,
        height: number_field(fields, 3, 0.0)?,
        left: number_field(fields, 4, 0.0)?,
        top: number_field(fields, 5, 0.0)?,
        right: number_field(fields, 6, 0.0)?,
        bottom: number_field(fields, 7, 0.0)?,
    };
    if region.is_valid() {
        Ok(region)
    } else {
        Err(Fail::type_error(
            "a region must be shares of the area that lie inside it (a width and a height above 0), and rooms of at least 0",
        ))
    }
}

/// Whether the plugin floated the client.
fn floating_of(held: &ClientRef) -> Res<Val> {
    state_of(held).map(|state| Val::Bool(state.floating()))
}

fn set_floating(held: &ClientRef, value: &Val) -> Res<()> {
    let floating = value.bool()?;
    edit(held.ctx, |st| st.set_floating(held.node, floating))
}

/// The rectangle the client floats at, or none while the library keeps none.
fn floating_bounds_of(held: &ClientRef) -> Res<Val> {
    Ok(state_of(held)?.float_rect().map_or(Val::None, |rect| rect_val(&rect)))
}

fn set_floating_bounds(held: &ClientRef, value: &Val) -> Res<()> {
    let bounds = (!value.is_none())
        .then(|| checked_rect(value, "floating_bounds"))
        .transpose()?;
    write(held, |state| state.set_float_rect(bounds))
}

/// The client of the core's `Client` `client`, for the member `member` of the core's class that the library adds.
fn augment_ref(cx: &Cx<'_>, member: &str, client: &Val) -> Res<ClientRef> {
    let ctx = cx.ctx();
    let node = client_node(ctx, member, client)?;
    Ok(ClientRef { ctx, node })
}

/// `client.floating`: as `ClientState.floating` of the window.
pub(crate) fn client_floating(cx: &Cx<'_>, client: &Val) -> Res<Val> {
    floating_of(&augment_ref(cx, "floating", client)?)
}

/// `client.floating = value`: as a write of `ClientState.floating`.
pub(crate) fn set_client_floating(cx: &Cx<'_>, client: &Val, value: &Val) -> Res<Val> {
    set_floating(&augment_ref(cx, "floating", client)?, value)?;
    Ok(Val::None)
}

/// `client.floatingBounds`: as `ClientState.floatingBounds` of the window.
pub(crate) fn client_floating_bounds(cx: &Cx<'_>, client: &Val) -> Res<Val> {
    floating_bounds_of(&augment_ref(cx, "floatingBounds", client)?)
}

/// `client.floatingBounds = value`: as a write of `ClientState.floatingBounds`; none forgets the rectangle.
pub(crate) fn set_client_floating_bounds(cx: &Cx<'_>, client: &Val, value: &Val) -> Res<Val> {
    set_floating_bounds(&augment_ref(cx, "floatingBounds", client)?, value)?;
    Ok(Val::None)
}

/// `client.keep_above`: whether the window stays over the windows of its workspace that are not kept above: the user's choice when there
/// is one, else a rule's word (`keep_above_rule`).
pub(crate) fn client_keep_above(cx: &Cx<'_>, client: &Val) -> Res<Val> {
    state_of(&augment_ref(cx, "keep_above", client)?).map(|state| Val::Bool(state.keep_above()))
}

/// `client.keep_above = value`: the user's choice, which a rule's word no longer changes. A window that is kept above now goes on top.
pub(crate) fn set_client_keep_above(cx: &Cx<'_>, client: &Val, value: &Val) -> Res<Val> {
    let above = value.bool()?;
    change_keep_above(cx, &augment_ref(cx, "keep_above", client)?, |state| {
        state.choose_keep_above(above);
    })
}

/// `client.keep_above_rule`: a rule's word that the window is kept above, whatever the user chose.
pub(crate) fn client_keep_above_rule(cx: &Cx<'_>, client: &Val) -> Res<Val> {
    state_of(&augment_ref(cx, "keep_above_rule", client)?).map(|state| Val::Bool(state.keep_above_rule()))
}

/// `client.keep_above_rule = value`: counts while the user made no choice. A window that is kept above now goes on top.
pub(crate) fn set_client_keep_above_rule(cx: &Cx<'_>, client: &Val, value: &Val) -> Res<Val> {
    let above = value.bool()?;
    change_keep_above(cx, &augment_ref(cx, "keep_above_rule", client)?, |state| {
        state.set_keep_above_rule(above);
    })
}

/// Makes `change` to whether `held` is kept above, and raises the window when it is kept above now and was not before.
fn change_keep_above(cx: &Cx<'_>, held: &ClientRef, change: impl FnOnce(&mut ClientProps)) -> Res<Val> {
    let before = state_of(held)?.keep_above();
    write(held, |state| {
        change(state);
        Ok(())
    })?;
    if !before && state_of(held)?.keep_above() {
        crate::policy::raise_kept_above(cx, held.node)?;
    }
    Ok(Val::None)
}

/// Implements the client classes.
pub(super) fn register(builder: &mut Builder) {
    register_collection(builder);
    register_state(builder);
}

/// What `restore_snap` of the desks says to the library: where a client was snapped and floated before.
pub(super) fn restore_snap(ctx: GnoblinCtx, client: NodeId, zone: u32, floating: &Val) -> Res<()> {
    let floating = rect_of(floating)?;
    edit(ctx, |st| {
        st.restore_snap(
            client,
            Snap {
                zone,
                floating,
                region: None,
            },
        )
    })
}
