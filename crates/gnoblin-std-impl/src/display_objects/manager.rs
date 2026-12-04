//! `display_manager`: `gnoblin.displays` and `gnoblin.outputs.profiles`, and what changes them.
//!
//! The display manager of the removed TypeScript library was the reference. The lists are the library's (`displays.rs`): this service hands out
//! their objects and passes a plugin's changes to them. The root lists `displays` and `output_profiles` (`lists.rs`) are the same lists seen
//! as collections, and use the functions here.

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{Res, Val};

use super::display::{display_of, display_val};
use super::profile::{profile_of, profile_val};
use super::{edit, look};
use crate::displays::Hid;

fn displays_val(cx: &mut Cx<'_>, list: Vec<Hid>) -> Res<Vec<Val>> {
    list.into_iter().map(|hid| display_val(cx, hid)).collect()
}

fn maybe_display(cx: &mut Cx<'_>, hid: Option<Hid>) -> Res<Val> {
    match hid {
        Some(hid) => display_val(cx, hid),
        None => Ok(Val::None),
    }
}

/// The displays in the list, as objects, in order.
pub(super) fn display_list(cx: &mut Cx<'_>) -> Res<Val> {
    let list = look(cx.ctx(), |st| Ok(st.disp.display_list.clone()))?;
    displays_val(cx, list).map(Val::List)
}

/// The profiles in the list, as objects, in the order they were added.
pub(super) fn profile_list(cx: &mut Cx<'_>) -> Res<Val> {
    let list = look(cx.ctx(), |st| Ok(st.disp.profile_list.clone()))?;
    list.into_iter()
        .map(|hid| profile_val(cx, hid))
        .collect::<Res<Vec<_>>>()
        .map(Val::List)
}

/// The display in the list with the id `id`, or none.
pub(super) fn display_by_id(cx: &mut Cx<'_>, id: &str) -> Res<Val> {
    let found = look(cx.ctx(), |st| {
        Ok(st
            .disp
            .display_list
            .iter()
            .copied()
            .find(|hid| st.disp.displays.get(hid).is_some_and(|rec| rec.id == id)))
    })?;
    maybe_display(cx, found)
}

/// The profile in the list with the id `id`, or none.
pub(super) fn profile_by_id(cx: &mut Cx<'_>, id: &str) -> Res<Val> {
    let found = look(cx.ctx(), |st| {
        Ok(st
            .disp
            .profile_list
            .iter()
            .copied()
            .find(|hid| st.disp.profiles.get(hid).is_some_and(|rec| rec.id == id)))
    })?;
    match found {
        Some(hid) => profile_val(cx, hid),
        None => Ok(Val::None),
    }
}

/// Stops managing every profile.
pub(super) fn clear_profiles(ctx: GnoblinCtx) -> Res<()> {
    edit(ctx, |st| {
        for profile in st.disp.profile_list.clone() {
            st.remove_profile(profile);
        }
        Ok(())
    })
}

pub(super) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("display_manager")
        .ctor(|cx, _| {
            let ctx = cx.ctx();
            crate::events::open(ctx).map_err(gnoblin_object::Fail::from)?;
            crate::generation::hold(ctx, crate::generation::Kind::DisplayManager, 0, cx.me());
            Ok(())
        })
        .get("displays", |_, cx| display_list(cx))
        .get("profiles", |_, cx| profile_list(cx))
        .method("add_profile", |_, cx, args| {
            let profile = profile_of(cx, &args[0])?;
            edit(cx.ctx(), |st| st.add_profile(profile))?;
            Ok(Val::None)
        })
        .method("remove_profile", |_, cx, args| {
            let profile = profile_of(cx, &args[0])?;
            edit(cx.ctx(), |st| {
                st.profile(profile)?;
                Ok(st.remove_profile(profile))
            })
            .map(Val::Bool)
        })
        .method("profile_named", |_, cx, args| profile_by_id(cx, args[0].text()?))
        .method("add_display", |_, cx, args| {
            let display = display_of(cx, &args[0])?;
            edit(cx.ctx(), |st| st.add_display(display))?;
            Ok(Val::None)
        })
        .method("remove_display", |_, cx, args| {
            let display = display_of(cx, &args[0])?;
            edit(cx.ctx(), |st| st.remove_display(display)).map(Val::Bool)
        })
        .method("replace_display", |_, cx, args| {
            let (old, next) = (display_of(cx, &args[0])?, display_of(cx, &args[1])?);
            edit(cx.ctx(), |st| st.replace_display(old, next))?;
            Ok(Val::None)
        })
        .method("clear_displays", |_, cx, _| {
            edit(cx.ctx(), |st| {
                st.clear_displays();
                Ok(())
            })?;
            Ok(Val::None)
        })
        .method("display_named", |_, cx, args| display_by_id(cx, args[0].text()?))
        .method("display_at", |_, cx, args| {
            let (x, y) = (args[0].double()?, args[1].double()?);
            let found = edit(cx.ctx(), |st| Ok(st.display_at(x, y)))?;
            maybe_display(cx, found)
        })
        .method("reflow", |_, cx, _| {
            edit(cx.ctx(), |st| {
                st.reflow_displays();
                Ok(())
            })?;
            Ok(Val::None)
        })
        .method("snapshot", |_, cx, _| {
            edit(cx.ctx(), |st| Ok(st.snapshot_displays())).map(Val::Uint)
        })
        .method("restore", |_, cx, args| {
            let token = args[0].uint()?;
            edit(cx.ctx(), |st| {
                st.restore_displays(token);
                Ok(())
            })?;
            Ok(Val::None)
        });
    register_input_augment(builder);
}

/// `input_context_augment`: `input.activeDisplay` of a core input context, the display under the context's pointer. A context whose
/// pointer has not moved yet is off every output, which `display_at` answers with the primary display.
fn register_input_augment(builder: &mut Builder) {
    let _ = builder
        .class::<()>("input_context_augment")
        .ctor(|_, _| Ok(()))
        .method("active_display", |_, cx, args| {
            let (Val::Object { obj, .. } | Val::Foreign { obj, .. }) = &args[0] else {
                return Err(gnoblin_object::Fail::type_error(
                    "`activeDisplay` acts on an input context of the core",
                ));
            };
            let core = crate::object::core_api(cx.ctx())?;
            let class = core.class("input_context")?;
            let pointer = core.get(*obj, core.member(class, gnoblin_core_abi::MEMBER_PROPERTY, "pointer")?)?;
            let (x, y) = if pointer.is_none() {
                (f64::NEG_INFINITY, f64::NEG_INFINITY)
            } else {
                let fields = pointer.record()?;
                (fields[0].double()?, fields[1].double()?)
            };
            let found = edit(cx.ctx(), |st| Ok(st.display_at(x, y)))?;
            maybe_display(cx, found)
        });
}
