//! The record of a generation and its retire order, without a core: each test makes a record by hand (no shutdown hook is registered)
//! and retires it as the hook or its guard does. The tests of `tests/generations.rs` retire generations of the real core.

use std::rc::{Rc, Weak};

use gnoblin_core_abi::{self as abi, GnoblinCtx};

use super::{GENERATIONS, GenerationRecord, Kind, RetireStep, STEPS, find, kept_for, model_of, retire};

/// Kinds of the identity map, every one.
const KINDS: [Kind; 12] = [
    Kind::Transition,
    Kind::Style,
    Kind::Workspace,
    Kind::Collection,
    Kind::WorkspaceList,
    Kind::Profile,
    Kind::Display,
    Kind::Viewport,
    Kind::DisplayManager,
    Kind::WindowState,
    Kind::DisplayList,
    Kind::ProfileList,
];

/// Makes the record of `ctx` without a core (no hook), as `of` does after the core accepts the hook.
fn record(ctx: GnoblinCtx) -> Rc<GenerationRecord> {
    let generation = Rc::new(GenerationRecord::new(ctx));
    GENERATIONS.with(|all| all.borrow_mut().insert(ctx, Rc::clone(&generation)));
    generation
}

/// Gives the record of `ctx` one entry of every kind it keeps that needs no core.
fn hold_one_of_each(generation: &GenerationRecord, ctx: GnoblinCtx) {
    for (n, kind) in (1_u64..).zip(KINDS) {
        generation.objects.insert(kind, n, 100 + n);
    }
    generation.collection_styles.borrow_mut().insert(200, (Vec::new(), 1));
    generation.layouts.borrow_mut().insert(300, (Weak::new(), 301));
    generation.told.borrow_mut().insert(1, vec![2]);
    crate::object::client::client_arrived(ctx, 7);
}

fn steps_of(ctx: GnoblinCtx) -> Vec<RetireStep> {
    STEPS.with(|steps| {
        steps
            .borrow()
            .iter()
            .filter(|(one, _)| *one == ctx)
            .map(|(_, step)| *step)
            .collect()
    })
}

fn nonzero(ctx: GnoblinCtx) -> Vec<(&'static str, usize)> {
    kept_for(ctx).into_iter().filter(|(_, count)| *count != 0).collect()
}

#[test]
fn a_retired_generation_s_record_and_objects_hold_nothing() {
    let ctx = 0x7e57_0001;
    let generation = record(ctx);
    hold_one_of_each(&generation, ctx);
    for kind in KINDS {
        assert_eq!(generation.objects.count(kind), 1, "{kind:?} is held before the retire");
    }
    assert_eq!(
        nonzero(ctx),
        [
            ("generation", 1),
            ("style objects", 1),
            ("collection styles", 1),
            ("transition handles", 1),
            ("workspace objects", 3),
            ("display objects", 6),
            ("layout objects", 1),
            ("clients held", 1),
        ],
        "the record holds one of each before the retire"
    );
    drop(generation);
    retire(ctx, true);
    assert!(find(ctx).is_none(), "the record goes");
    assert_eq!(
        nonzero(ctx),
        [],
        "the record and the object library hold nothing for the generation"
    );
    assert_eq!(crate::object::with_lib(|lib| lib.live_objects(ctx)), 0);
}

#[test]
fn an_abandoned_generation_s_record_holds_nothing_either() {
    let ctx = 0x7e57_0002;
    let generation = record(ctx);
    hold_one_of_each(&generation, ctx);
    drop(generation);
    retire(ctx, false);
    assert_eq!(nonzero(ctx), []);
}

#[test]
fn a_replaced_generation_retires_in_the_seven_steps_in_order() {
    let ctx = 0x7e57_0003;
    drop(record(ctx));
    retire(ctx, true);
    assert_eq!(
        steps_of(ctx),
        [
            RetireStep::Stage,
            RetireStep::Collect,
            RetireStep::HandOver,
            RetireStep::Parts,
            RetireStep::Objects,
            RetireStep::Model,
            RetireStep::Mark,
        ]
    );
}

#[test]
fn an_abandoned_generation_hands_nothing_on() {
    let ctx = 0x7e57_0004;
    drop(record(ctx));
    retire(ctx, false);
    assert_eq!(
        steps_of(ctx),
        [
            RetireStep::Stage,
            RetireStep::Parts,
            RetireStep::Objects,
            RetireStep::Model,
            RetireStep::Mark,
        ]
    );
}

#[test]
fn a_generation_retires_once_and_is_refused_after() {
    let ctx = 0x7e57_0005;
    drop(record(ctx));
    assert!(
        matches!(model_of(ctx), Ok(None)),
        "a live generation without a model is not refused"
    );
    retire(ctx, true);
    retire(ctx, false);
    assert_eq!(steps_of(ctx).len(), 7, "the second end finds nothing to retire");
    let Err(refused) = model_of(ctx) else {
        panic!("a retired generation is refused");
    };
    assert_eq!(refused.code, abi::E_RETIRED);
    assert_eq!(refused.message, "the generation has retired; its std objects are gone");
}
