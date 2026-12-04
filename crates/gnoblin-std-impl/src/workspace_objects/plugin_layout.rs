//! A layout an object of the plugin implements: the interface `layout` of the object protocol, reached from the layout pass.
//!
//! The library calls these methods from its pass, outside any borrow of its state and never inside a call of the plugin's, so a layout may
//! call back into the library (`invalidate`, a read of the workspace) while it runs. A method the plugin did not define is never called
//! across the boundary (`PluginImpl::has`): the library does what it does for a layout with no such hook. What a layout answers is checked
//! as the library checks a layout of the C table (`layout.rs`), with the same words, so a placement for a node that is not one of the
//! workspace's clients, or with a number that is not finite, refuses the whole answer before anything is written.

use std::rc::Rc;

use gnoblin_core::host::Rect;
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Cx, PluginImpl};
use gnoblin_object::{Fail, MemberId, Res, Val};
use gnoblin_std_abi::{GnoblinStdSplit, STD_AXIS_X, STD_AXIS_Y, STD_SPLIT_CROSS};

use super::values::{client_of, client_val, clients_val, member_val, rect_field, rect_of, rect_val, wire_of};
use crate::error::{Fail as StdFail, Res as StdRes};
use crate::layout::{LayoutContext, Placement};
use crate::object::record::{field, flag_field, number_field, record};
use crate::state::NodeId;

/// The members of the interface `layout`, by id.
#[derive(Clone, Copy, Debug)]
pub(super) struct LayoutMemberIds {
    pub(super) compute: MemberId,
    pub(super) client_added: MemberId,
    pub(super) client_removed: MemberId,
    pub(super) area_changed: MemberId,
    pub(super) clients_swapped: MemberId,
    pub(super) revision: MemberId,
    pub(super) find_split: MemberId,
    pub(super) set_split: MemberId,
    pub(super) reset_split: MemberId,
}

impl LayoutMemberIds {
    /// The ids of the interface's methods.
    pub(super) fn of(cx: &Cx<'_>) -> Res<LayoutMemberIds> {
        let class = cx.class_named("layout")?;
        let method = |name: &str| cx.member_of(class, gnoblin_core_abi::MEMBER_METHOD, name);
        Ok(LayoutMemberIds {
            compute: method("compute")?,
            client_added: method("client_added")?,
            client_removed: method("client_removed")?,
            area_changed: method("area_changed")?,
            clients_swapped: method("clients_swapped")?,
            revision: method("revision")?,
            find_split: method("find_split")?,
            set_split: method("set_split")?,
            reset_split: method("reset_split")?,
        })
    }
}

/// A layout the plugin implemented, as a workspace holds it.
pub(crate) struct ObjectLayout {
    ctx: GnoblinCtx,
    plugin: Rc<PluginImpl>,
    ids: LayoutMemberIds,
}

fn failed(fail: Fail) -> StdFail {
    StdFail::from(fail)
}

impl ObjectLayout {
    pub(super) fn new(ctx: GnoblinCtx, plugin: Rc<PluginImpl>, ids: LayoutMemberIds) -> ObjectLayout {
        ObjectLayout { ctx, plugin, ids }
    }

    /// Whether the plugin implemented `member`.
    fn has(&self, member: MemberId) -> bool {
        self.plugin.has(member)
    }

    /// Calls `member` with `args`: each object in them handed out first, as a listener's are, since the plugin takes the references it is
    /// given. Arguments that cannot be handed out are not passed.
    fn call(&self, member: MemberId, args: &[Val]) -> Res<Val> {
        crate::object::with_lib(|lib| lib.hand_out(self.ctx, args))?;
        self.plugin.call(member, args)
    }

    /// Calls a hook the plugin implemented. A hook that fails is the log's business: the layout pass goes on, as it does for a layout of
    /// the C table.
    fn hook(&self, member: MemberId, what: &str, args: Res<Vec<Val>>) {
        if !self.has(member) {
            return;
        }
        if let Err(fail) = args.and_then(|args| self.call(member, &args))
            && let Ok(g) = gnoblin_core::private::gnoblin_for(self.ctx)
        {
            g.log_at(
                crate::object::failure_level(fail.code),
                &format!("gnoblin-std: a layout's {what} failed: {}", fail.message),
            );
        }
    }

    /// What the layout is told, as a `layout_context` value.
    fn context(&self, cx: &LayoutContext) -> Res<Val> {
        context_val(self.ctx, cx)
    }

    /// Where the tiled clients go: the plugin's `compute`.
    pub(crate) fn compute(&self, cx: &LayoutContext) -> StdRes<Vec<Placement>> {
        let answer = self
            .context(cx)
            .and_then(|context| self.call(self.ids.compute, &[context]))
            .map_err(|fail| {
                let message = format!("the layout's compute failed: {}", fail.message);
                StdFail::from(fail).with_message(message)
            })?;
        placements_of(self.ctx, &answer, &cx.children).map_err(failed)
    }

    /// A client joined the workspace.
    pub(crate) fn client_added(&self, cx: &LayoutContext, client: NodeId) {
        let args = (|| Ok(vec![self.context(cx)?, client_val(self.ctx, client)?]))();
        self.hook(self.ids.client_added, "client_added", args);
    }

    /// A client left the workspace.
    pub(crate) fn client_removed(&self, cx: &LayoutContext, client: NodeId) {
        let args = (|| Ok(vec![self.context(cx)?, client_val(self.ctx, client)?]))();
        self.hook(self.ids.client_removed, "client_removed", args);
    }

    /// The workspace's rectangle changed.
    pub(crate) fn area_changed(&self, before: &Rect, now: &Rect) {
        self.hook(
            self.ids.area_changed,
            "area_changed",
            Ok(vec![rect_val(before), rect_val(now)]),
        );
    }

    /// Two clients traded places in the workspace's order.
    pub(crate) fn clients_swapped(&self, a: NodeId, b: NodeId) {
        let args = (|| Ok(vec![client_val(self.ctx, a)?, client_val(self.ctx, b)?]))();
        self.hook(self.ids.clients_swapped, "clients_swapped", args);
    }

    /// The number that changes when the layout's own options do. A layout with no `revision` never changes by itself.
    pub(crate) fn revision(&self) -> u64 {
        if !self.has(self.ids.revision) {
            return 0;
        }
        self.plugin
            .call(self.ids.revision, &[])
            .and_then(|answer| answer.uint())
            .unwrap_or(0)
    }

    /// Whether the plugin implemented `client_removed`, so the layout hands the keyboard on itself.
    pub(crate) fn handles_removal(&self) -> bool {
        self.has(self.ids.client_removed)
    }

    /// The divider a drag that pressed `client` at (`x`, `y`) would move.
    pub(crate) fn find_split(&self, client: NodeId, x: f64, y: f64) -> Option<GnoblinStdSplit> {
        if !self.has(self.ids.find_split) {
            return None;
        }
        let args = client_val(self.ctx, client).map(|client| vec![client, Val::Double(x), Val::Double(y)]);
        let answer = args.and_then(|args| self.call(self.ids.find_split, &args)).ok()?;
        // The answer is a list of one divider, or an empty list when the point has none.
        split_raw(answer.list().ok()?.first()?).ok()
    }

    /// Moves the dividers `find_split` returned; `cross_ratio` is NaN when the drag has no second one.
    pub(crate) fn set_split(&self, token: u64, ratio: f64, cross_ratio: f64) {
        self.hook(
            self.ids.set_split,
            "set_split",
            Ok(vec![
                Val::Uint(token),
                Val::Double(ratio),
                if cross_ratio.is_nan() {
                    Val::None
                } else {
                    Val::Double(cross_ratio)
                },
            ]),
        );
    }

    /// Puts the dividers `find_split` returned back as they were.
    pub(crate) fn reset_split(&self, token: u64) {
        self.hook(self.ids.reset_split, "reset_split", Ok(vec![Val::Uint(token)]));
    }
}

// ---- values ---------------------------------------------------------------------------------------------------------------------

/// The text id of the workspace the library calls `id`, or empty when it has no such workspace (a layout asked outside a workspace).
fn workspace_text(ctx: GnoblinCtx, id: crate::state::Id) -> String {
    crate::state::find(ctx)
        .and_then(|std| {
            std.st
                .try_borrow()
                .ok()
                .and_then(|st| st.ws.get(&id).map(|workspace| workspace.id().to_owned()))
        })
        .unwrap_or_default()
}

/// What a layout is told, as a `layout_context` value.
pub(super) fn context_val(ctx: GnoblinCtx, cx: &LayoutContext) -> Res<Val> {
    Ok(record(vec![
        Val::Text(workspace_text(ctx, cx.workspace)),
        clients_val(ctx, cx.children.iter().copied())?,
        rect_val(&cx.area),
        Val::Double(cx.gap_inner),
        Val::Double(cx.gap_outer),
        cx.focused
            .map(|focused| client_val(ctx, focused))
            .transpose()?
            .unwrap_or(Val::None),
    ]))
}

/// What a `layout_context` value says, for a call that gives a layout a context by hand.
pub(super) fn context_of(ctx: GnoblinCtx, value: &Val) -> Res<LayoutContext> {
    let fields = value.record()?;
    let children = field(fields, 1)
        .ok_or_else(|| Fail::type_error("a layout context needs its `children`"))?
        .list()?
        .iter()
        .map(|child| client_of(ctx, "children", child))
        .collect::<Res<Vec<_>>>()?;
    let area = field(fields, 2).ok_or_else(|| Fail::type_error("a layout context needs its `area`"))?;
    Ok(LayoutContext {
        workspace: 0,
        children,
        area: rect_of(area)?,
        gap_inner: number_field(fields, 3, 0.0)?,
        gap_outer: number_field(fields, 4, 0.0)?,
        focused: field(fields, 5)
            .map(|focused| client_of(ctx, "focused", focused))
            .transpose()?,
        pointer: None,
    })
}

/// A placement as a `layout_placement` value.
pub(super) fn placement_val(ctx: GnoblinCtx, placement: &Placement) -> Res<Val> {
    Ok(record(vec![
        client_val(ctx, placement.node)?,
        placement.bounds.as_ref().map_or(Val::None, rect_val),
        Val::Bool(placement.visible),
        Val::Bool(placement.tiled),
        Val::Double(placement.z),
        flat_triple(placement.rotation, 0.0),
        flat_triple(placement.scale, 1.0),
        placement.offset.map_or(Val::None, |(x, _)| Val::Double(x)),
        placement.offset.map_or(Val::None, |(_, y)| Val::Double(y)),
        // The resolved placement has no transform: its parts are the flat fields.
        Val::None,
    ]))
}

/// The flat `rotation` or `scale` of a resolved placement: the three numbers, or `Val::None` for the `identity` along each axis, so a
/// layout that spreads the placement and sets a `transform` keeps the transform's own rotation and scale.
fn flat_triple(values: [f64; 3], identity: f64) -> Val {
    if values == [identity; 3] {
        return Val::None;
    }
    Val::List(values.iter().map(|number| Val::Double(*number)).collect())
}

/// How far the rectangle moves, from the flat `offset_x` and `offset_y` and the `transform`'s position: a flat axis that is given wins,
/// and one that is not comes from the position (0 without one).
fn offset_of(x: Option<&Val>, y: Option<&Val>, position: Option<[f64; 3]>) -> Res<Option<(f64, f64)>> {
    let [px, py] = position.map_or([0.0; 2], |position| [position[0], position[1]]);
    Ok(match (x, y, position) {
        (None, None, None) => None,
        (x, y, _) => Some((x.map_or(Ok(px), Val::double)?, y.map_or(Ok(py), Val::double)?)),
    })
}

/// The three numbers of the placement `index`'s `what` (`rotation` or `scale`), or `default` when it gave none.
fn triple(value: Option<&Val>, default: [f64; 3], index: usize, node: NodeId, what: &str) -> Res<[f64; 3]> {
    let Some(value) = value else { return Ok(default) };
    let refuse = || {
        Fail::type_error(format!(
            "placement {index} {what} must be three finite numbers (the placement is for node {node})"
        ))
    };
    let [x, y, z] = value.list()? else {
        return Err(refuse());
    };
    let numbers = [x.double()?, y.double()?, z.double()?];
    if !numbers.iter().all(|number| number.is_finite()) {
        return Err(refuse());
    }
    Ok(numbers)
}

/// The placements a layout answered, each checked against the clients it was asked about.
pub(super) fn placements_of(ctx: GnoblinCtx, answer: &Val, children: &[NodeId]) -> Res<Vec<Placement>> {
    let items = answer.list().map_err(|_| {
        Fail::type_error(format!(
            "compute must answer a list of placements, got {}",
            answer.kind_name()
        ))
    })?;
    let mut placements = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let fields = item.record()?;
        let node = client_of(
            ctx,
            "node",
            field(fields, 0).ok_or_else(|| Fail::type_error("a placement needs the `node` it is for"))?,
        )?;
        if !children.contains(&node) {
            return Err(Fail::type_error(format!(
                "placement for node {node}, which is not one of the workspace's clients"
            )));
        }
        let bounds = rect_field(fields, 1)?;
        if let Some(bounds) = &bounds {
            if ![bounds.x, bounds.y, bounds.width, bounds.height]
                .iter()
                .all(|n| n.is_finite())
            {
                return Err(Fail::type_error(format!(
                    "placement for node {node}: bounds must be finite numbers"
                )));
            }
            if bounds.width < 0.0 || bounds.height < 0.0 {
                return Err(Fail::type_error(format!(
                    "placement for node {node}: bounds must have a width and a height of at least 0"
                )));
            }
        }
        // The `transform` gives what the flat fields leave out: a flat field that is given wins. A `z` of 0 is the depth that was not
        // given, since the record fills it in.
        let moved = match field(fields, 9) {
            Some(transform) => {
                let given = crate::math::given_of(transform)?;
                crate::math::spatial::transform_from(&format!("placement {index} transform"), &given)
                    .map_err(Fail::from)?
            }
            None => Default::default(),
        };
        let flat_z = number_field(fields, 4, 0.0)?;
        let z = if flat_z == 0.0 {
            moved.position.map_or(0.0, |position| position[2])
        } else {
            flat_z
        };
        let offset = offset_of(field(fields, 7), field(fields, 8), moved.position)?;
        let numbers = [z, offset.map_or(0.0, |(x, _)| x), offset.map_or(0.0, |(_, y)| y)];
        if !numbers.iter().all(|number| number.is_finite()) {
            return Err(Fail::type_error(format!(
                "placement for node {node}: z, rotation, scale and offset must be finite numbers"
            )));
        }
        placements.push(Placement {
            node,
            bounds,
            visible: flag_field(fields, 2, true)?,
            tiled: flag_field(fields, 3, false)?,
            z,
            rotation: triple(
                field(fields, 5),
                moved.rotation.unwrap_or([0.0; 3]),
                index,
                node,
                "rotation",
            )?,
            scale: triple(field(fields, 6), moved.scale.unwrap_or([1.0; 3]), index, node, "scale")?,
            offset,
        });
    }
    Ok(placements)
}

/// A divider as a `layout_split` value.
pub(super) fn split_val(split: &GnoblinStdSplit) -> Val {
    let axis = |wire: u32| member_val(if wire == STD_AXIS_Y { 1 } else { 0 });
    let cross = split.flags & STD_SPLIT_CROSS != 0;
    record(vec![
        Val::Uint(split.token),
        axis(split.axis),
        Val::Int(i64::from(split.direction)),
        Val::Double(split.span),
        Val::Double(split.min),
        Val::Double(split.max),
        Val::Double(split.ratio),
        if cross { axis(split.cross_axis) } else { Val::None },
        Val::Int(i64::from(split.cross_direction)),
        Val::Double(split.cross_span),
        Val::Double(split.cross_min),
        Val::Double(split.cross_max),
        Val::Double(split.cross_ratio),
    ])
}

/// The divider a `layout_split` value says.
pub(super) fn split_raw(value: &Val) -> Res<GnoblinStdSplit> {
    let fields = value.record()?;
    let axis = |at: usize| -> Res<u32> {
        match field(fields, at) {
            Some(axis) => Ok(if wire_of(axis)? == 1 { STD_AXIS_Y } else { STD_AXIS_X }),
            None => Ok(STD_AXIS_X),
        }
    };
    let direction = |at: usize| -> Res<i32> {
        Ok(match field(fields, at) {
            Some(direction) if direction.int()? < 0 => -1,
            _ => 1,
        })
    };
    let cross = field(fields, 7).is_some();
    Ok(GnoblinStdSplit {
        size: size_of::<GnoblinStdSplit>() as u32,
        flags: if cross { STD_SPLIT_CROSS } else { 0 },
        token: field(fields, 0).map_or(Ok(0), Val::uint)?,
        axis: axis(1)?,
        direction: direction(2)?,
        span: number_field(fields, 3, 1.0)?,
        min: number_field(fields, 4, 0.0)?,
        max: number_field(fields, 5, 1.0)?,
        ratio: number_field(fields, 6, 0.5)?,
        cross_axis: axis(7)?,
        cross_direction: direction(8)?,
        cross_span: number_field(fields, 9, 1.0)?,
        cross_min: number_field(fields, 10, 0.0)?,
        cross_max: number_field(fields, 11, 1.0)?,
        cross_ratio: number_field(fields, 12, 0.5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(value: &Val) -> Vec<f64> {
        value.list().unwrap().iter().map(|n| n.double().unwrap()).collect()
    }

    /// A placement with no rotation or scale leaves them out, so a layout that spreads it and sets a `transform` keeps the
    /// transform's rotation and scale (`workspace.toml`: "left out, none" / "left out, 1 along each").
    #[test]
    fn identity_rotation_and_scale_are_left_out() {
        assert!(matches!(flat_triple([0.0; 3], 0.0), Val::None));
        assert!(matches!(flat_triple([1.0; 3], 1.0), Val::None));
        assert_eq!(numbers(&flat_triple([0.0, 0.5, 0.0], 0.0)), [0.0, 0.5, 0.0]);
        assert_eq!(numbers(&flat_triple([2.0, 1.0, 1.0], 1.0)), [2.0, 1.0, 1.0]);
    }

    /// Giving only one offset axis takes the other from the transform's position, not 0.
    #[test]
    fn a_missing_offset_axis_falls_back_to_the_transform_position() {
        let (x, y) = (Val::Double(7.0), Val::Double(9.0));
        let position = Some([30.0, 40.0, 5.0]);
        assert_eq!(offset_of(Some(&x), None, position).unwrap(), Some((7.0, 40.0)));
        assert_eq!(offset_of(None, Some(&y), position).unwrap(), Some((30.0, 9.0)));
        assert_eq!(offset_of(Some(&x), Some(&y), position).unwrap(), Some((7.0, 9.0)));
        assert_eq!(offset_of(None, None, position).unwrap(), Some((30.0, 40.0)));
        assert_eq!(offset_of(Some(&x), None, None).unwrap(), Some((7.0, 0.0)));
        assert_eq!(offset_of(None, None, None).unwrap(), None);
    }
}
