//! What a plugin says about a client (`client_state` of the object protocol, `plugin_state.rs` behind it): a write of one property leaves the
//! others, a value the record cannot hold is refused with the words the library has always used, and a client that is not in the tree is
//! refused by every member that needs one.
//!
//! The object adapter writes each property alone. It used to read the whole record, change a field and write the whole record back, so a
//! property the write did not name travelled through it; these tests are the cases where that could have shown.

#[path = "ui/rig.rs"]
mod rig;

use gnoblin_core_abi as abi;
use gnoblin_object::Val;
use rig::{Rig, W, b, d, en, t};

macro_rules! veq {
    ($a:expr, $b:expr $(, $($message:tt)+)?) => {
        assert_eq!(format!("{:?}", $a), format!("{:?}", $b) $(, $($message)+)?)
    };
}

/// A record of numbers, to write.
fn record(numbers: &[f64]) -> Val {
    Val::Record {
        class: 0,
        fields: numbers.iter().copied().map(d).collect(),
    }
}

/// The numbers of a record that was read, or none for none: the class a read record has is the protocol's, not the test's.
fn numbers(value: &Val) -> Option<Vec<f64>> {
    match value {
        Val::None => None,
        Val::Record { fields, .. } => Some(
            fields
                .iter()
                .map(|field| match field {
                    Val::Double(number) => *number,
                    other => panic!("{other:?} is not a number"),
                })
                .collect(),
        ),
        other => panic!("{other:?} is not a record"),
    }
}

/// A world of one workspace and one window (node 3), and the state of that window.
fn world() -> (Rig, W) {
    let rig = Rig::scratch_policy(1);
    let list = rig.make("workspaces", &[]);
    let main = rig.make("workspace", &[("id", t("main"))]);
    list.call("add", &[main.val()]);
    let mut rig = rig;
    rig.settle();
    let state = match rig.function("client_state", "of", &[rig.client(3)]) {
        Val::Object { class, obj } => W {
            api: rig.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    };
    (rig, state)
}

#[test]
fn a_write_of_one_property_leaves_the_others() {
    let (_rig, state) = world();
    state.set("floating_bounds", record(&[10.0, 20.0, 300.0, 200.0]));
    state.set("min_size", record(&[100.0, 50.0]));
    state.set("max_size", record(&[900.0, 700.0]));
    state.set("inset", record(&[30.0, 2.0, 3.0, 4.0]));
    state.set("floating", b(true));

    state.set("min_size", record(&[120.0, 60.0]));
    assert_eq!(numbers(&state.get("min_size")), Some(vec![120.0, 60.0]));
    assert_eq!(numbers(&state.get("max_size")), Some(vec![900.0, 700.0]));
    assert_eq!(
        numbers(&state.get("floating_bounds")),
        Some(vec![10.0, 20.0, 300.0, 200.0])
    );
    assert_eq!(numbers(&state.get("inset")), Some(vec![30.0, 2.0, 3.0, 4.0]));
    veq!(state.get("floating"), b(true));

    state.set("floating_bounds", record(&[1.0, 2.0, 3.0, 4.0]));
    assert_eq!(numbers(&state.get("floating_bounds")), Some(vec![1.0, 2.0, 3.0, 4.0]));
    assert_eq!(numbers(&state.get("min_size")), Some(vec![120.0, 60.0]));
    assert_eq!(numbers(&state.get("max_size")), Some(vec![900.0, 700.0]));
    assert_eq!(numbers(&state.get("inset")), Some(vec![30.0, 2.0, 3.0, 4.0]));

    state.set("inset", record(&[0.0, 0.0, 0.0, 0.0]));
    assert_eq!(numbers(&state.get("inset")), Some(vec![0.0; 4]));
    assert_eq!(numbers(&state.get("max_size")), Some(vec![900.0, 700.0]));
    assert_eq!(numbers(&state.get("floating_bounds")), Some(vec![1.0, 2.0, 3.0, 4.0]));
    veq!(state.get("floating"), b(true));

    state.set("floating", b(false));
    assert_eq!(numbers(&state.get("min_size")), Some(vec![120.0, 60.0]));
    assert_eq!(numbers(&state.get("floating_bounds")), Some(vec![1.0, 2.0, 3.0, 4.0]));
    veq!(state.get("floating"), b(false));
}

#[test]
fn a_snapped_client_keeps_its_snap_through_the_writes_of_the_other_properties() {
    let (mut rig, state) = world();
    veq!(
        state.call("snap_to", &[en(1), record(&[0.0, 0.0, 1000.0, 800.0]), b(true)]),
        b(true)
    );
    rig.settle();
    let snap = state.get("snap");
    assert_ne!(format!("{snap:?}"), format!("{:?}", Val::None), "the client is snapped");
    state.set("min_size", record(&[100.0, 50.0]));
    state.set("floating_bounds", record(&[1.0, 2.0, 3.0, 4.0]));
    state.set("inset", record(&[1.0, 1.0, 1.0, 1.0]));
    state.set("floating", b(true));
    veq!(state.get("snap"), snap, "the writes left the snap");
}

#[test]
fn a_value_the_record_cannot_hold_is_refused_in_the_words_it_always_was_and_changes_nothing() {
    let (_rig, state) = world();
    state.set("inset", record(&[30.0, 2.0, 2.0, 2.0]));
    state.set("max_size", record(&[900.0, 700.0]));
    let refusal = |result: Result<(), gnoblin_object::Fail>| result.expect_err("refused").message;

    let negative = refusal(state.try_set("inset", record(&[-1.0, 0.0, 0.0, 0.0])));
    assert!(
        negative.contains("a client's frame inset must be four finite numbers of at least 0"),
        "{negative}"
    );
    let infinite = refusal(state.try_set("inset", record(&[f64::INFINITY, 0.0, 0.0, 0.0])));
    assert!(infinite.contains("four finite numbers of at least 0"), "{infinite}");
    let size = refusal(state.try_set("min_size", record(&[f64::NAN, 5.0])));
    assert!(size.contains("a size limit is two finite numbers"), "{size}");
    let rect = refusal(state.try_set("floating_bounds", record(&[0.0, 0.0, f64::NAN, 5.0])));
    assert!(rect.contains("floating_bounds"), "{rect}");

    assert_eq!(numbers(&state.get("inset")), Some(vec![30.0, 2.0, 2.0, 2.0]));
    assert_eq!(numbers(&state.get("max_size")), Some(vec![900.0, 700.0]));
    assert_eq!(numbers(&state.get("min_size")), None);
    assert_eq!(numbers(&state.get("floating_bounds")), None);
}

#[test]
fn a_client_that_left_the_tree_is_refused_by_every_member_that_needs_it() {
    let (mut rig, state) = world();
    rig.external_destroy(3);
    rig.settle();
    let says = |result: Result<Val, gnoblin_object::Fail>| {
        let fail = result.expect_err("refused");
        assert_eq!(fail.code, abi::E_NO_SUCH_NODE, "{}", fail.message);
        assert!(fail.message.contains("node 3 is not a client"), "{}", fail.message);
    };
    let area = record(&[0.0, 0.0, 1000.0, 800.0]);
    says(state.try_call("snap_to", &[en(1), area, b(true)]));
    says(state.try_call("unsnap", &[]));
    says(state.try_call("forget_snap", &[]));
    for name in ["floating", "inset", "min_size", "max_size", "floating_bounds", "snap"] {
        let member = state
            .api
            .member(state.class, abi::MEMBER_PROPERTY, name)
            .expect("member");
        says(state.api.get(state.obj, member));
    }
}
