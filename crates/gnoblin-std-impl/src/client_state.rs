//! The C table's view of a client's state (`client_state`, `client_set_state`, `client_snap`, `client_unsnap`): `GnoblinStdClientState`
//! and its flag bits are a codec of [`ClientProps`](crate::plugin_state::ClientProps), which is where the rules are. Nothing past this
//! file knows the struct: the object protocol (`workspace_objects/clients.rs`) and the frame decorations call the record directly.
//!
//! A write of the struct is a whole-record write, as the ABI says: the inset, both limits, the floating rectangle and the fitted frame
//! are taken from it (a flag that is clear takes the value away), the snap and the floating flag are not touched. A plugin that reads
//! the struct, changes a field and writes it back therefore keeps the rest; one that builds it afresh sets them all.
#![allow(unsafe_code)]

use gnoblin_core::host::Rect;
use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinNode};
use gnoblin_std_abi::{
    GnoblinStdClientState, GnoblinStdRect, STD_CLIENT_HAS_FITTED, STD_CLIENT_HAS_FLOATING, STD_CLIENT_HAS_MAX,
    STD_CLIENT_HAS_MIN, STD_CLIENT_LAYOUT_HIDES, STD_SNAP_NONE,
};

use crate::error::Fail;
use crate::floating::Inset;
use crate::plugin_state::{ClientProps, Tiling, check_finite};
use crate::table::{call, fill_out, mutate, read, read_ext};

fn rect_out(rect: &Rect) -> GnoblinStdRect {
    GnoblinStdRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn rect_in(rect: &GnoblinStdRect) -> Rect {
    Rect::new(rect.x, rect.y, rect.width, rect.height)
}

/// The `GnoblinStdClientState` of a client's state. `layout_hides`: the last layout pass hid the client.
fn encode(state: &ClientProps, layout_hides: bool) -> GnoblinStdClientState {
    let mut flags = 0;
    let (min_width, min_height) = state.min().map_or((0.0, 0.0), |size| {
        flags |= STD_CLIENT_HAS_MIN;
        size
    });
    let (max_width, max_height) = state.max().map_or((0.0, 0.0), |size| {
        flags |= STD_CLIENT_HAS_MAX;
        size
    });
    let floating = state.float_rect().map_or_else(
        || rect_out(&Rect::new(0.0, 0.0, 0.0, 0.0)),
        |rect| {
            flags |= STD_CLIENT_HAS_FLOATING;
            rect_out(&rect)
        },
    );
    let (snap_zone, snap_floating) = state
        .snap()
        .map_or((STD_SNAP_NONE, Rect::new(0.0, 0.0, 0.0, 0.0)), |snap| {
            (snap.zone, snap.floating)
        });
    let fitted = state.fitted().map_or(Inset::default(), |inset| {
        flags |= STD_CLIENT_HAS_FITTED;
        inset
    });
    if layout_hides {
        flags |= STD_CLIENT_LAYOUT_HIDES;
    }
    let inset = state.inset();
    GnoblinStdClientState {
        size: size_of::<GnoblinStdClientState>() as u32,
        flags,
        inset_top: inset.top,
        inset_right: inset.right,
        inset_bottom: inset.bottom,
        inset_left: inset.left,
        min_width,
        min_height,
        max_width,
        max_height,
        floating,
        snap_zone,
        reserved: 0,
        snap_floating: rect_out(&snap_floating),
        fitted_top: fitted.top,
        fitted_right: fitted.right,
        fitted_bottom: fitted.bottom,
        fitted_left: fitted.left,
    }
}

/// Refuses a struct with a number that is not finite in the fields the record validates, whether its flag is set or not.
fn check(raw: &GnoblinStdClientState) -> Result<(), Fail> {
    check_finite(&[
        raw.inset_top,
        raw.inset_right,
        raw.inset_bottom,
        raw.inset_left,
        raw.min_width,
        raw.min_height,
        raw.max_width,
        raw.max_height,
        raw.floating.x,
        raw.floating.y,
        raw.floating.width,
        raw.floating.height,
    ])
}

/// Sets what `raw` carries on `state`: the inset (as `owner`'s frame), both limits, the floating rectangle and the fitted frame.
fn decode(state: &mut ClientProps, raw: &GnoblinStdClientState, owner: GnoblinCtx) -> Result<(), Fail> {
    let has = |flag: u32| raw.flags & flag != 0;
    state.set_inset(
        Inset {
            top: raw.inset_top,
            right: raw.inset_right,
            bottom: raw.inset_bottom,
            left: raw.inset_left,
        },
        owner,
    )?;
    state.set_min(has(STD_CLIENT_HAS_MIN).then_some((raw.min_width, raw.min_height)))?;
    state.set_max(has(STD_CLIENT_HAS_MAX).then_some((raw.max_width, raw.max_height)))?;
    state.set_float_rect(has(STD_CLIENT_HAS_FLOATING).then(|| rect_in(&raw.floating)))?;
    state.restore_fitted(has(STD_CLIENT_HAS_FITTED).then_some(Inset {
        top: raw.fitted_top,
        right: raw.fitted_right,
        bottom: raw.fitted_bottom,
        left: raw.fitted_left,
    }));
    Ok(())
}

pub(crate) unsafe extern "C" fn client_state(
    ctx: GnoblinCtx,
    client: GnoblinNode,
    out: *mut GnoblinStdClientState,
) -> i32 {
    call("client_state", || {
        let state = read(ctx, |st| {
            let rec = st.known_client(client)?;
            Ok(encode(&rec.state, rec.shown_by_layout == Some(false)))
        })?;
        // SAFETY: the caller guarantees `out` is null or a `GnoblinStdClientState` whose first field is its size.
        unsafe { fill_out(out, &state, "client state") }?;
        Ok(abi::E_OK)
    })
}

pub(crate) unsafe extern "C" fn client_set_state(
    ctx: GnoblinCtx,
    client: GnoblinNode,
    state: *const GnoblinStdClientState,
) -> i32 {
    call("client_set_state", || {
        // SAFETY: the caller guarantees `state` is null or a `GnoblinStdClientState` whose first field is its size.
        let raw = unsafe { read_ext(state, "client state") }?;
        mutate(ctx, |st| {
            check(&raw)?;
            st.write_client_state(client, |state| decode(state, &raw, ctx))
                .map(|()| abi::E_OK)
        })
    })
}

pub(crate) unsafe extern "C" fn client_snap(
    ctx: GnoblinCtx,
    client: GnoblinNode,
    zone: u32,
    area: *const GnoblinStdRect,
    edge_tiling: u32,
) -> i32 {
    call("client_snap", || {
        // SAFETY: the caller guarantees `area` is null or a readable `GnoblinStdRect`.
        let area = match unsafe { area.as_ref() } {
            Some(area) => rect_in(area),
            None => return Err(Fail::err("client_snap: a null area")),
        };
        mutate(ctx, |st| {
            st.snap_known(client, Tiling::Zone(zone), &area, edge_tiling != 0)
                .map(i32::from)
        })
    })
}

pub(crate) unsafe extern "C" fn client_unsnap(ctx: GnoblinCtx, client: GnoblinNode, forget: u32) -> i32 {
    call("client_unsnap", || {
        mutate(ctx, |st| st.unsnap_known(client, forget != 0).map(i32::from))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_survives_the_struct() {
        let mut state = ClientProps::default();
        state
            .set_inset(
                Inset {
                    top: 30.0,
                    right: 2.0,
                    bottom: 3.0,
                    left: 4.0,
                },
                1,
            )
            .unwrap();
        state.set_min(Some((100.0, 50.0))).unwrap();
        state.set_float_rect(Some(Rect::new(1.0, 2.0, 3.0, 4.0))).unwrap();
        state.restore_fitted(Some(Inset::default()));
        let raw = encode(&state, true);
        assert_eq!(raw.size as usize, size_of::<GnoblinStdClientState>());
        assert_eq!(
            raw.flags,
            STD_CLIENT_HAS_MIN | STD_CLIENT_HAS_FLOATING | STD_CLIENT_HAS_FITTED | STD_CLIENT_LAYOUT_HIDES
        );
        let mut back = ClientProps::default();
        decode(&mut back, &raw, 1).unwrap();
        assert_eq!(back.inset(), state.inset());
        assert_eq!((back.min(), back.max()), (state.min(), None));
        assert_eq!(back.float_rect(), state.float_rect());
        assert_eq!(back.fitted(), state.fitted());
        assert_eq!(raw.snap_zone, STD_SNAP_NONE);
    }

    #[test]
    fn a_number_that_is_not_finite_is_refused_whether_its_flag_is_set_or_not() {
        let mut raw = encode(&ClientProps::default(), false);
        assert!(check(&raw).is_ok());
        raw.max_height = f64::NAN;
        assert!(check(&raw).is_err());
    }
}
