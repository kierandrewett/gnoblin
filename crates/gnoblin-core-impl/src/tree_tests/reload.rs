//! What a reload hands from one generation to the next, and what an abandoned stage gives back: nodes found again by
//! name, ephemeral nodes that die with their generation, the versioned state, and the writes,
//! names and state a failed stage must not leave behind.
//!
//! A "reload" here is what `NativePlugin::reload` does, done by hand on the registry so that each step can be looked at: a staged
//! generation runs its `init` against the live instance, the old one ends, the new one takes over, the old one retires.

use super::*;
use gnoblin_plugin_host::generation::PluginRef;
use gnoblin_tree_client::tree_mirror::{MirrorValue, TxOp};

fn adopt(ctx: GnoblinCtx, class_name: &str, name: &str, flags: u32) -> (i32, u64) {
    let mut node = 0;
    // SAFETY: `node_adopt` is a function of the core's table; `name` is `len` readable bytes and `node` a live local.
    let rc = unsafe { (api().node_adopt)(ctx, class(class_name), name.as_ptr(), name.len(), flags, &raw mut node) };
    (rc, node)
}

fn keep(ctx: GnoblinCtx, key: &str, bytes: &[u8], version: u32) -> i32 {
    // SAFETY: `state_put` is a function of the core's table; both ranges are live for the call.
    unsafe { (api().state_put)(ctx, key.as_ptr(), key.len(), bytes.as_ptr(), bytes.len(), version) }
}

fn kept(ctx: GnoblinCtx, key: &str) -> Option<(Vec<u8>, u32)> {
    let mut buf = GnoblinBuf {
        ptr: core::ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    let mut version = 0;
    // SAFETY: `state_get` is a function of the core's table; `buf` and `version` are live locals.
    let rc = unsafe { (api().state_get)(ctx, key.as_ptr(), key.len(), &raw mut buf, &raw mut version) };
    if rc == abi::E_NO_SUCH_MEMBER {
        return None;
    }
    assert_eq!(rc, abi::E_OK, "{}", last_error());
    // SAFETY: the core lent `len` bytes at `ptr`.
    let bytes = unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec();
    // SAFETY: `buf_free` is a function of the core's table, given a buffer it lent.
    assert_eq!(unsafe { (api().buf_free)(&raw mut buf) }, abi::E_OK);
    Some((bytes, version))
}

fn new_nodes(comp: &FakeCompositor) -> usize {
    comp.ops().iter().filter(|op| matches!(op, TxOp::New { .. })).count()
}

fn dispatch(ctx: GnoblinCtx) {
    // SAFETY: `dispatch` is a function of the core's table.
    unsafe { (api().dispatch)(ctx, 0) };
}

/// The commit of a reload: the old generation's code ends, the new generation takes over, the old one retires.
fn commit(old: GnoblinCtx, new: GnoblinCtx) {
    registry::run_shutdown_hooks(old);
    registry::activate(new).expect("the staged generation takes over");
    registry::finish_retire(old);
    dispatch(new);
}

#[test]
fn a_node_adopted_by_name_is_the_same_node_in_the_next_generation_and_nothing_is_made_twice() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    let (rc, badge) = adopt(first, "buffer", "badge", 0);
    assert_eq!(rc, abi::E_OK, "{}", last_error());
    let (rc, again) = adopt(first, "buffer", "badge", 0);
    assert_eq!(
        (rc, again),
        (abi::E_OK, badge),
        "asking twice in one generation is the same node"
    );
    rig.dispatch();
    assert_eq!(
        rig.comp.named("badge"),
        Some(badge),
        "the node carries its name in the compositor"
    );
    assert_eq!(new_nodes(&rig.comp), 1);

    let next = Gen::staged();
    let (rc, adopted) = adopt(next.ctx, "buffer", "badge", 0);
    assert_eq!(rc, abi::ADOPTED, "an earlier generation made it");
    assert_eq!(adopted, badge, "the same node, so the same id");
    commit(first, next.ctx);
    assert_eq!(new_nodes(&rig.comp), 1, "the reload made no second node");
    assert!(rig.comp.exists(badge), "and did not destroy the first");
    assert_eq!(rig.comp.destroys_of(badge), 0);

    // A third generation adopts it again, and a name of another class is another node.
    let third = Gen::staged();
    assert_eq!(adopt(third.ctx, "buffer", "badge", 0), (abi::ADOPTED, badge));
    let (rc, other) = adopt(third.ctx, "view", "badge", 0);
    assert_eq!(rc, abi::E_OK, "a name is per class: {}", last_error());
    assert_ne!(other, badge);
    commit(next.ctx, third.ctx);
    registry::finish_retire(third.ctx);
}

#[test]
fn a_node_the_plugin_destroyed_is_made_again_under_its_name() {
    let _serial = serial();
    let rig = rig();
    let (rc, badge) = adopt(rig.ctx(), "buffer", "badge", 0);
    assert_eq!(rc, abi::E_OK);
    rig.dispatch();
    // SAFETY: `write_destroy` is a function of the core's table.
    assert_eq!(unsafe { (api().write_destroy)(rig.ctx(), badge) }, abi::E_OK);
    rig.dispatch();
    assert!(!rig.comp.exists(badge));
    // The compositor's batch reaches the plugin's mirror on a later turn.
    // SAFETY: `node_exists` is a function of the core's table.
    rig.dispatch_until(|| unsafe { (api().node_exists)(rig.ctx(), badge) } == 0);

    let next = Gen::staged();
    let (rc, fresh) = adopt(next.ctx, "buffer", "badge", 0);
    assert_eq!(rc, abi::E_OK, "nothing is left to adopt: {}", last_error());
    assert_ne!(fresh, badge, "node ids are never reused");
    commit(rig.ctx(), next.ctx);
    registry::finish_retire(next.ctx);
}

#[test]
fn an_ephemeral_node_dies_with_its_generation_unless_the_next_one_adopts_it() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    let (_, toast) = adopt(first, "buffer", "toast", abi::NODE_FLAG_EPHEMERAL);
    let (_, overlay) = adopt(first, "buffer", "overlay", abi::NODE_FLAG_EPHEMERAL);
    let (_, badge) = adopt(first, "buffer", "badge", 0);
    let (_, plain) = {
        let mut node = 0;
        // SAFETY: `write_create` is a function of the core's table.
        let rc = unsafe { (api().write_create)(first, class("buffer"), &raw mut node) };
        (rc, node)
    };
    rig.dispatch();
    for node in [toast, overlay, badge, plain] {
        assert!(rig.comp.exists(node));
    }

    let next = Gen::staged();
    assert_eq!(
        adopt(next.ctx, "buffer", "overlay", abi::NODE_FLAG_EPHEMERAL),
        (abi::ADOPTED, overlay),
        "the new generation still wants the overlay"
    );
    // Nothing dies while the generation is only staged: a failed reload must leave the toast on the screen.
    dispatch(first);
    assert!(rig.comp.exists(toast), "staged is not committed");

    commit(first, next.ctx);
    assert!(
        !rig.comp.exists(toast),
        "an ephemeral node nobody adopted is destroyed at the takeover"
    );
    assert_eq!(rig.comp.destroys_of(toast), 1);
    assert!(rig.comp.exists(overlay), "an adopted one stays");
    assert!(
        rig.comp.exists(badge),
        "a node that is not ephemeral outlives its generation"
    );
    assert!(rig.comp.exists(plain), "so does one `write_create` made");
    assert!(
        rig.comp.exists(WINDOW),
        "the compositor's own nodes are not the reload's to touch"
    );

    // The overlay is ephemeral for the generation that adopted it: a third that does not ask for it ends it.
    let third = Gen::staged();
    commit(next.ctx, third.ctx);
    assert!(!rig.comp.exists(overlay));
    assert!(rig.comp.exists(badge));
    assert_eq!(rig.comp.destroys_of(WINDOW), 0);
    registry::finish_retire(third.ctx);
}

#[test]
fn a_failed_stage_gives_back_what_its_init_wrote_named_and_kept() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    let (_, badge) = adopt(first, "buffer", "badge", abi::NODE_FLAG_EPHEMERAL);
    assert_eq!(keep(first, "count", &[1], 1), abi::E_OK);
    rig.dispatch();
    let made = new_nodes(&rig.comp);

    let failing = Gen::staged();
    // Its `init` adopts the badge (claiming it), makes a node of its own, writes a property, and keeps state: then it fails.
    assert_eq!(adopt(failing.ctx, "buffer", "badge", 0), (abi::ADOPTED, badge));
    let (rc, ghost) = adopt(failing.ctx, "buffer", "ghost", 0);
    assert_eq!(rc, abi::E_OK);
    assert_eq!(set(failing.ctx, ghost, "buffer", "x", &double(7.0), 0.0), abi::E_OK);
    assert_eq!(keep(failing.ctx, "count", &[99], 2), abi::E_OK);
    assert_eq!(keep(failing.ctx, "extra", &[7, 7], 1), abi::E_OK);
    assert_eq!(
        kept(failing.ctx, "count"),
        Some((vec![99], 2)),
        "the staged generation reads what it wrote"
    );
    registry::finish_retire(failing.ctx);

    // The running generation serves on; the compositor was never told of the ghost; the state is as it was.
    rig.dispatch();
    assert_eq!(new_nodes(&rig.comp), made, "the abandoned stage made no node");
    assert_eq!(rig.comp.named("ghost"), None);
    assert_eq!(kept(first, "count"), Some((vec![1], 1)), "value and version come back");
    assert_eq!(kept(first, "extra"), None, "a key the stage added is gone");

    // The names are as they were: the ghost is new again, and the badge was not claimed by the failed generation, so a later
    // generation that does not adopt it ends it.
    let next = Gen::staged();
    assert_eq!(
        adopt(next.ctx, "buffer", "ghost", 0).0,
        abi::E_OK,
        "the ghost was forgotten"
    );
    commit(first, next.ctx);
    assert!(
        !rig.comp.exists(badge),
        "the failed generation's claim on the badge was undone, so it is unadopted and ephemeral"
    );
    assert_eq!(kept(next.ctx, "count"), Some((vec![1], 1)));
    registry::finish_retire(next.ctx);
}

#[test]
fn a_stage_that_flushed_before_it_failed_keeps_the_nodes_the_compositor_has_and_says_so() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    rig.dispatch();

    let failing = Gen::staged();
    let (rc, late) = adopt(failing.ctx, "buffer", "late", abi::NODE_FLAG_EPHEMERAL);
    assert_eq!(rc, abi::E_OK);
    // SAFETY: `flush` is a function of the core's table; no callback is given, so nothing is adopted.
    assert_eq!(
        unsafe { (api().flush)(failing.ctx, None, core::ptr::null_mut(), None, core::ptr::null_mut()) },
        abi::E_OK
    );
    assert!(rig.comp.exists(late), "the transaction went out");
    registry::finish_retire(failing.ctx);
    assert!(
        rig.comp.exists(late),
        "what the compositor holds cannot be taken back by a rollback"
    );

    // Its name stays, so the next generation finds the node instead of leaving it orphaned.
    let next = Gen::staged();
    assert_eq!(adopt(next.ctx, "buffer", "late", 0), (abi::ADOPTED, late));
    commit(first, next.ctx);
    assert!(rig.comp.exists(late));
    registry::finish_retire(next.ctx);
}

#[test]
fn state_is_kept_by_name_with_its_version_and_a_committed_stage_keeps_what_it_wrote() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    assert_eq!(keep(first, "counters", &[3, 0, 0, 0], 1), abi::E_OK);
    assert_eq!(keep(first, "layout", b"tall", 7), abi::E_OK);

    let next = Gen::staged();
    assert_eq!(
        kept(next.ctx, "counters"),
        Some((vec![3, 0, 0, 0], 1)),
        "the next generation reads it by name"
    );
    assert_eq!(
        kept(next.ctx, "layout"),
        Some((b"tall".to_vec(), 7)),
        "and the version its writer gave it, so it can tell a layout it understands from one it does not"
    );
    assert_eq!(kept(next.ctx, "never-kept"), None);
    // Version 2 of the counters: the new code migrated them.
    assert_eq!(keep(next.ctx, "counters", &[4, 0, 0, 0, 0, 0, 0, 0], 2), abi::E_OK);
    commit(first, next.ctx);
    assert_eq!(
        kept(next.ctx, "counters"),
        Some((vec![4, 0, 0, 0, 0, 0, 0, 0], 2)),
        "a committed stage's writes stay"
    );
    registry::finish_retire(next.ctx);
}

#[test]
fn state_the_old_generation_writes_as_it_ends_is_read_by_a_post_the_new_one_made_in_init() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    assert_eq!(keep(first, "count", &[1], 1), abi::E_OK);

    // The new generation's `init` ran before the old one ended, so it read the old value; the old generation's shutdown hook
    // then writes the final one. A post queued in `init` runs at the first dispatch after the takeover, which is the place to
    // read what the old generation wrote as it ended.
    let next = Gen::staged();
    assert_eq!(kept(next.ctx, "count"), Some((vec![1], 1)));
    registry::run_shutdown_hooks(first);
    assert_eq!(
        keep(first, "count", &[42], 1),
        abi::E_OK,
        "the old generation still writes while it ends"
    );
    registry::activate(next.ctx).unwrap();
    registry::finish_retire(first);
    assert_eq!(kept(next.ctx, "count"), Some((vec![42], 1)));
    registry::finish_retire(next.ctx);
}

#[test]
fn node_adopt_refuses_what_cannot_be_adopted_and_says_why() {
    let _serial = serial();
    let rig = rig();
    let ctx = rig.ctx();
    let (rc, _) = adopt(ctx, "buffer", "", 0);
    assert_eq!(rc, abi::E_ERR);
    assert_eq!(last_error(), "E_ERR: node_adopt: a node needs a name to be found by");
    let (rc, _) = adopt(ctx, "buffer", "x", 0x80);
    assert_eq!(rc, abi::E_ERR);
    assert_eq!(
        last_error(),
        "E_ERR: node_adopt: 0x80 holds flags this core does not know"
    );
    // A class of a namespace other than the tree has no nodes to adopt.
    let (rc, _) = adopt(ctx, "gnoblin.session", "x", 0);
    assert_eq!(rc, abi::E_NO_SUCH_MEMBER, "{}", last_error());
    assert_eq!(
        last_error(),
        "E_NO_SUCH_MEMBER: node_adopt: `gnoblin.session` is not a class of the tree"
    );

    let retired = Gen::staged();
    registry::finish_retire(retired.ctx);
    let (rc, _) = adopt(retired.ctx, "buffer", "x", 0);
    assert_eq!(rc, abi::E_RETIRED, "a retired generation adopts nothing");
    assert!(last_error().starts_with("E_RETIRED: generation "), "{}", last_error());
}

#[test]
fn a_live_generations_request_for_a_reload_reaches_the_controller_once() {
    let _serial = serial();
    let rig = rig();
    let _ = host::take_reload_request();
    for _ in 0..2 {
        // SAFETY: `request_reload` is a function of the core's table.
        assert_eq!(unsafe { (api().request_reload)(rig.ctx()) }, abi::E_OK);
    }
    assert_eq!(
        host::take_reload_request(),
        Some(host::ReloadTrigger::Plugin),
        "two asks are one reload"
    );
    assert_eq!(host::take_reload_request(), None);
}

/// A write of `node`'s `effects` through the table: one shadow of `blur`.
fn write_effects(ctx: GnoblinCtx, node: u64, blur: f64) -> i32 {
    // SAFETY: an all-zero effect record is a valid one: no text, no parameters, every number zero.
    let mut effect: abi::GnoblinEffect = unsafe { core::mem::zeroed() };
    effect.size = size_of::<abi::GnoblinEffect>() as u32;
    effect.kind = abi::EFFECT_SHADOW;
    effect.blur_radius = blur;
    effect.colour = GnoblinStr::borrowed("#00000066");
    let mut value = blank_value();
    value.kind = abi::VALUE_EFFECTS;
    value.ptr = (&raw const effect).cast();
    value.len = 1;
    set(ctx, node, "window", "effects", &value, 0.0)
}

/// `node_effects_serial` of `node`: the code and the serial.
fn effects_serial(ctx: GnoblinCtx, node: u64) -> (i32, u64) {
    let mut serial = u64::MAX;
    // SAFETY: `node_effects_serial` is a function of the core's table and `serial` a live local.
    let rc = unsafe { (api().node_effects_serial)(ctx, node, &raw mut serial) };
    (rc, if rc == abi::E_OK { serial } else { 0 })
}

#[test]
fn the_serial_of_a_nodes_effects_numbers_the_plugins_writes_and_a_failed_stage_gives_its_own_back() {
    let _serial = serial();
    let rig = rig();
    let first = rig.ctx();
    assert_eq!(
        effects_serial(first, WINDOW),
        (abi::E_OK, 0),
        "nothing of the plugin's wrote the effects yet"
    );
    assert_eq!(write_effects(first, WINDOW, 4.0), abi::E_OK, "{}", last_error());
    let (_, one) = effects_serial(first, WINDOW);
    assert!(one > 0, "a write takes a serial");
    assert_eq!(set(first, WINDOW, "window", "opacity", &double(0.5), 0.0), abi::E_OK);
    assert_eq!(
        effects_serial(first, WINDOW),
        (abi::E_OK, one),
        "a write of another property is not a write of the effects"
    );

    // A stage that writes the effects takes the next serial; abandoned, it gives the old one back, and nobody takes its number again.
    let failing = Gen::staged();
    assert_eq!(write_effects(failing.ctx, WINDOW, 9.0), abi::E_OK);
    let (_, staged) = effects_serial(failing.ctx, WINDOW);
    assert!(staged > one);
    registry::finish_retire(failing.ctx);
    assert_eq!(
        effects_serial(first, WINDOW),
        (abi::E_OK, one),
        "the failed stage's write went with the stage"
    );

    // A stage that takes over keeps what it wrote.
    let next = Gen::staged();
    assert_eq!(write_effects(next.ctx, WINDOW, 9.0), abi::E_OK);
    let (_, kept) = effects_serial(next.ctx, WINDOW);
    assert!(kept > staged, "a serial an abandoned stage took is not taken twice");
    commit(first, next.ctx);
    assert_eq!(effects_serial(next.ctx, WINDOW), (abi::E_OK, kept));
    assert_eq!(
        effects_serial(next.ctx, 999_999).0,
        abi::E_NO_SUCH_NODE,
        "a node the tree does not hold has no serial"
    );
    registry::finish_retire(next.ctx);
}

/// An active generation of the plugin numbered `number`, as the loader makes one for a module. The generations the other tests make
/// belong to plugin 0.
fn generation_of_plugin(number: u64) -> Gen {
    let ctx = registry::new_plugin_context(&PluginRef::new(number, "plugin"), "plugin", 0);
    registry::activate(ctx).expect("a staged generation takes over");
    Gen { ctx }
}

/// A node made with `write_create`, in no parent yet.
fn make(ctx: GnoblinCtx, class_name: &str) -> u64 {
    let mut node = 0;
    // SAFETY: `write_create` is a function of the core's table and `node` a live local.
    let rc = unsafe { (api().write_create)(ctx, class(class_name), &raw mut node) };
    assert_eq!(rc, abi::E_OK, "{}", last_error());
    node
}

/// `node` last in `parent`.
fn put(ctx: GnoblinCtx, parent: u64, node: u64) {
    // SAFETY: `write_insert` is a function of the core's table.
    let rc = unsafe { (api().write_insert)(ctx, parent, node, -1) };
    assert_eq!(rc, abi::E_OK, "{}", last_error());
}

#[test]
fn a_plugin_that_stops_takes_every_node_it_made_with_it_and_leaves_what_is_not_its_own() {
    let _serial = serial();
    let rig = rig();
    let survivor = make(rig.ctx(), "node");
    put(rig.ctx(), ROOT, survivor);

    let plugin = generation_of_plugin(7);
    let other = generation_of_plugin(8);
    let (_, toast) = adopt(plugin.ctx, "buffer", "toast", abi::NODE_FLAG_EPHEMERAL);
    let (_, badge) = adopt(plugin.ctx, "buffer", "badge", 0);
    let holder = make(plugin.ctx, "node");
    let plain = make(plugin.ctx, "buffer");
    for node in [toast, badge, holder] {
        put(plugin.ctx, ROOT, node);
    }
    put(plugin.ctx, holder, plain);
    // The compositor's window, and another plugin's node, sit inside the plugin's holder.
    put(plugin.ctx, holder, WINDOW);
    let guest = make(other.ctx, "node");
    put(other.ctx, holder, guest);
    rig.dispatch();
    for node in [toast, badge, holder, plain, guest, survivor] {
        assert!(rig.comp.exists(node), "node {node} is there while the plugin runs");
    }
    assert_eq!(rig.comp.parent_of(WINDOW), Some(holder));

    registry::run_shutdown_hooks(plugin.ctx);
    registry::finish_retire(plugin.ctx);
    rig.dispatch();

    for node in [toast, badge, holder, plain] {
        assert!(
            !rig.comp.exists(node),
            "node {node}, which the plugin made, goes when it stops"
        );
    }
    assert!(rig.comp.exists(WINDOW), "a window is the compositor's");
    assert_eq!(
        rig.comp.parent_of(WINDOW),
        Some(ROOT),
        "and it is put under the root, where it lives"
    );
    assert!(rig.comp.exists(guest), "another plugin's node is that plugin's");
    assert_eq!(rig.comp.parent_of(guest), Some(ROOT));
    assert!(rig.comp.exists(survivor), "so is a node of a plugin that did not stop");
    for node in [toast, badge, holder] {
        assert_eq!(rig.comp.destroys_of(node), 1, "node {node} is destroyed once");
    }
    assert_eq!(
        rig.comp.destroys_of(plain),
        0,
        "a node beneath one that goes needs no destroy of its own"
    );

    // A plugin that starts again finds nothing under its names: its nodes are made again.
    let again = generation_of_plugin(7);
    let (rc, fresh) = adopt(again.ctx, "buffer", "badge", 0);
    assert_eq!(rc, abi::E_OK, "nothing is left to adopt: {}", last_error());
    assert_ne!(fresh, badge);
}

#[test]
fn a_reload_does_not_take_the_nodes_the_old_generation_made_and_the_last_generation_stopping_does() {
    let _serial = serial();
    let rig = rig();
    let first = generation_of_plugin(7);
    let (_, badge) = adopt(first.ctx, "buffer", "badge", 0);
    let plain = make(first.ctx, "buffer");
    put(first.ctx, ROOT, badge);
    put(first.ctx, ROOT, plain);
    rig.dispatch();

    // The reload: a generation of the same plugin takes over, and the old one retires.
    let next = Gen {
        ctx: registry::new_plugin_context(&PluginRef::new(7, "plugin"), "plugin", 1),
    };
    assert_eq!(adopt(next.ctx, "buffer", "badge", 0), (abi::ADOPTED, badge));
    commit(first.ctx, next.ctx);
    rig.dispatch();
    assert!(
        rig.comp.exists(badge) && rig.comp.exists(plain),
        "a reload keeps the nodes"
    );

    // The plugin that was reloaded stops: now they go.
    registry::run_shutdown_hooks(next.ctx);
    registry::finish_retire(next.ctx);
    rig.dispatch();
    assert!(!rig.comp.exists(badge) && !rig.comp.exists(plain), "a stop takes them");
}

/// What the plugin holds of the seat: a grab on a node of its own, a chord, and the cursor it chose.
fn hold_the_seat(rig: &Rig, plugin: &Gen, seen: &Seen, held: u64) {
    let mut grab = claim_spec(abi::CLAIM_GRAB, "keyboard+pointer", "", 0, 0);
    grab.node = held;
    let chord = claim_spec(abi::CLAIM_CHORD, "<Super>space", "", 0, 0);
    for spec in [&grab, &chord] {
        // SAFETY: `claim` is a function of the core's table; `spec` and `seen` are live.
        let reg = unsafe { (api().claim)(plugin.ctx, SEAT, spec, Some(see_claim), seen.user(), Some(drop_seen)) };
        assert_ne!(reg, 0, "{}", last_error());
    }
    assert_eq!(
        set(plugin.ctx, SEAT, "seat", "cursor_shape", &string("grabbing"), 0.0),
        abi::E_OK
    );
    assert_eq!(
        set(plugin.ctx, SEAT, "seat", "cursor_hidden", &boolean(true), 0.0),
        abi::E_OK
    );
    rig.dispatch();
}

fn boolean(value: bool) -> GnoblinValue {
    GnoblinValue {
        kind: abi::VALUE_BOOL,
        bits: u64::from(value),
        ..blank_value()
    }
}

fn cursor(rig: &Rig) -> (Option<MirrorValue>, Option<MirrorValue>) {
    (
        rig.comp.value(SEAT, "cursor_shape"),
        rig.comp.value(SEAT, "cursor_hidden"),
    )
}

#[test]
fn a_plugin_that_stops_gives_back_its_grab_its_chords_and_its_cursor() {
    let _serial = serial();
    let rig = rig();
    let plugin = generation_of_plugin(7);
    let seen = Seen::new(plugin.ctx);
    let held = make(plugin.ctx, "buffer");
    put(plugin.ctx, ROOT, held);
    hold_the_seat(&rig, &plugin, &seen, held);
    assert_eq!(
        rig.comp.claimed(),
        ["keyboard+pointer", "<Super>space"].map(str::to_owned).to_vec(),
        "the plugin holds the grab and the chord"
    );
    assert_eq!(
        cursor(&rig),
        (Some(text("grabbing")), Some(MirrorValue::Bool(true))),
        "and chose the cursor"
    );

    registry::run_shutdown_hooks(plugin.ctx);
    registry::finish_retire(plugin.ctx);
    rig.dispatch();

    assert!(
        rig.comp.claimed().is_empty(),
        "the grab and the chord are the client's again"
    );
    assert_eq!(
        cursor(&rig),
        (Some(text("")), Some(MirrorValue::Bool(false))),
        "the cursor is the client's under the pointer again"
    );
    assert_eq!(
        seen.drops.load(Ordering::SeqCst),
        2,
        "each registration was dropped once"
    );
}

#[test]
fn a_reload_keeps_the_cursor_and_a_cursor_another_plugin_chose_after_stays_when_the_first_stops() {
    let _serial = serial();
    let rig = rig();
    let first = generation_of_plugin(7);
    let other = generation_of_plugin(8);
    assert_eq!(
        set(first.ctx, SEAT, "seat", "cursor_shape", &string("grabbing"), 0.0),
        abi::E_OK
    );
    rig.dispatch();

    // A reload is not a stop: the cursor stays for the generation that takes over.
    let next = Gen {
        ctx: registry::new_plugin_context(&PluginRef::new(7, "plugin"), "plugin", 1),
    };
    commit(first.ctx, next.ctx);
    rig.dispatch();
    assert_eq!(
        rig.comp.value(SEAT, "cursor_shape"),
        Some(text("grabbing")),
        "a reload keeps it"
    );

    // Plugin 8 chooses the cursor after plugin 7: plugin 7 stopping leaves plugin 8's choice.
    assert_eq!(
        set(other.ctx, SEAT, "seat", "cursor_shape", &string("text"), 0.0),
        abi::E_OK
    );
    rig.dispatch();
    registry::run_shutdown_hooks(next.ctx);
    registry::finish_retire(next.ctx);
    rig.dispatch();
    assert_eq!(
        rig.comp.value(SEAT, "cursor_shape"),
        Some(text("text")),
        "the cursor the other plugin chose stays"
    );

    // And its stopping gives it back.
    registry::run_shutdown_hooks(other.ctx);
    registry::finish_retire(other.ctx);
    rig.dispatch();
    assert_eq!(rig.comp.value(SEAT, "cursor_shape"), Some(text("")));
}
