//! The plugin's tree mirror and its transaction builder, with no retired involved.

use gnoblin_tree_client::tree_mirror::{
    Attached, MirrorApplied, MirrorChange, MirrorChangeKind, MirrorError, MirrorValue, NIL, NodeId, SnapshotBuilder,
    SnapshotNode, TreeMirror, TxBuilder, TxError, TxOp,
};

fn snap(id: NodeId, parent: NodeId, index: i64, class: &str) -> SnapshotNode {
    SnapshotNode {
        id,
        parent,
        index,
        class: class.to_owned(),
        title: String::new(),
        app_id: String::new(),
        props: Vec::new(),
    }
}

fn change(kind: MirrorChangeKind, node: NodeId) -> MirrorChange {
    MirrorChange {
        kind,
        node,
        class: String::new(),
        parent: NIL,
        index: 0,
        key: String::new(),
        value: None,
        removed: Vec::new(),
    }
}

/// root(1) -> [a(2), b(3)]; a -> [c(4)].
fn base_mirror() -> TreeMirror {
    let nodes = [
        snap(1, NIL, 0, "node"),
        snap(2, 1, 0, "node"),
        snap(3, 1, 1, "node"),
        snap(4, 2, 0, "node"),
    ];
    TreeMirror::from_snapshot(7, 1, 5, &nodes).expect("snapshot builds")
}

fn children(mirror: &TreeMirror, id: NodeId) -> Vec<NodeId> {
    mirror.node(id).expect("node present").children.clone()
}

#[test]
fn snapshot_chunks_rebuild_the_mirror_in_index_order() {
    let mut builder = SnapshotBuilder::new(Attached {
        epoch: 7,
        root: 1,
        serial: 5,
    });
    // Children arrive before their parent's chunk and out of index order.
    assert!(
        builder
            .chunk(5, 0, false, vec![snap(3, 1, 1, "node")])
            .expect("chunk 0")
            .is_none()
    );
    assert!(
        builder
            .chunk(5, 1, false, vec![snap(4, 2, 0, "node")])
            .expect("chunk 1")
            .is_none()
    );
    let mirror = builder
        .chunk(5, 2, true, vec![snap(1, NIL, 0, "node"), snap(2, 1, 0, "node")])
        .expect("chunk 2")
        .expect("last chunk finishes the snapshot");

    assert_eq!(mirror.epoch(), 7);
    assert_eq!(mirror.root(), 1);
    assert_eq!(mirror.serial(), 5);
    assert_eq!(children(&mirror, 1), vec![2, 3]);
    assert_eq!(children(&mirror, 2), vec![4]);
    assert_eq!(mirror.len(), 4);
}

#[test]
fn snapshot_chunks_out_of_order_are_refused() {
    let mut builder = SnapshotBuilder::new(Attached {
        epoch: 7,
        root: 1,
        serial: 5,
    });
    let err = builder
        .chunk(5, 1, true, vec![snap(1, NIL, 0, "node")])
        .expect_err("chunk 1 before chunk 0");
    assert!(matches!(err, MirrorError::Snapshot(_)), "{err:?}");
}

#[test]
fn snapshot_with_a_missing_parent_is_refused() {
    let err = TreeMirror::from_snapshot(7, 1, 5, &[snap(1, NIL, 0, "node"), snap(9, 42, 0, "node")])
        .expect_err("node 9 names a parent that is not in the snapshot");
    assert!(matches!(err, MirrorError::Snapshot(_)), "{err:?}");
}

#[test]
fn a_change_batch_updates_the_mirror() {
    let mut mirror = base_mirror();
    let mut created = change(MirrorChangeKind::Created, 10);
    created.class = "canvas".to_owned();
    let mut parented = change(MirrorChangeKind::Parented, 10);
    parented.parent = 3;
    parented.index = 0;
    let mut set = change(MirrorChangeKind::Set, 10);
    set.key = "opacity".to_owned();
    set.value = Some(MirrorValue::Double(0.5));

    let applied = mirror
        .apply_changes(6, &[created, parented, set])
        .expect("batch applies");

    assert_eq!(applied, MirrorApplied::MirrorApplied);
    assert_eq!(mirror.serial(), 6);
    assert_eq!(children(&mirror, 3), vec![10]);
    assert_eq!(mirror.node(10).expect("created").class, "Canvas");
    assert_eq!(mirror.value(10, "opacity"), Some(&MirrorValue::Double(0.5)));
}

#[test]
fn a_destroy_change_removes_the_subtree_and_its_parent_link() {
    let mut mirror = base_mirror();
    let mut destroyed = change(MirrorChangeKind::Destroyed, 2);
    destroyed.removed = vec![4];

    mirror.apply_changes(6, &[destroyed]).expect("batch applies");

    assert!(mirror.node(2).is_none());
    assert!(mirror.node(4).is_none());
    assert_eq!(children(&mirror, 1), vec![3]);
}

#[test]
fn a_destroy_whose_removed_list_names_the_root_removes_each_node_once() {
    // The scene's `removed` is the whole subtree, the root included (`Scene::remove_as`), which is
    // what the compositor sends. The root must not be counted twice.
    let mut mirror = base_mirror();
    let mut destroyed = change(MirrorChangeKind::Destroyed, 2);
    destroyed.removed = vec![2, 4];

    mirror
        .apply_changes(6, &[destroyed])
        .expect("a whole-subtree destroy applies");

    assert!(mirror.node(2).is_none());
    assert!(mirror.node(4).is_none());
    assert_eq!(children(&mirror, 1), vec![3]);
}

#[test]
fn a_stale_batch_is_ignored() {
    // F24: a batch at or before the mirror's serial is stale and changes nothing.
    let mut mirror = base_mirror();
    let before = mirror.dump();
    let mut set = change(MirrorChangeKind::Set, 2);
    set.key = "opacity".to_owned();
    set.value = Some(MirrorValue::Double(0.0));

    assert_eq!(
        mirror.apply_changes(5, &[set]).expect("stale batch"),
        MirrorApplied::Ignored
    );
    assert_eq!(mirror.dump(), before);
}

#[test]
fn a_missed_batch_is_a_gap_that_needs_a_reattach() {
    // F23: a batch past the next serial means one was missed.
    let mut mirror = base_mirror();
    let before = mirror.dump();
    let err = mirror.apply_changes(7, &[]).expect_err("serial 6 is missing");
    assert_eq!(err, MirrorError::Gap { expected: 6, got: 7 });
    assert_eq!(mirror.dump(), before);
}

#[test]
fn a_refused_transaction_leaves_the_mirror_unchanged() {
    // The plugin builds the ops and the compositor refuses them: the mirror only changes
    // when a change batch arrives, so dropping the builder leaves it as it was.
    let mirror = base_mirror();
    let before = mirror.dump();
    {
        let mut tx = TxBuilder::new();
        tx.set(&mirror, 2, "opacity", MirrorValue::Double(0.25), None, None)
            .expect("node 2 exists");
        tx.destroy(&mirror, 3).expect("node 3 exists");
        let _ = tx.into_transaction(&mirror, 6);
    }
    assert_eq!(mirror.dump(), before);
    assert_eq!(mirror.serial(), 5);
}

#[test]
fn a_first_write_to_a_node_shares_its_pictures_bytes_with_the_mirror_instead_of_copying_them() {
    let pixels: std::sync::Arc<[u8]> = vec![7; 4096].into();
    let mut picture = snap(2, 1, 0, "buffer");
    picture
        .props
        .push(("pixels".to_owned(), MirrorValue::Bytes(pixels.clone())));
    let mirror = TreeMirror::from_snapshot(7, 1, 5, &[snap(1, NIL, 0, "node"), picture]).expect("snapshot builds");
    let mut tx = TxBuilder::new();

    tx.set(&mirror, 2, "x", MirrorValue::Double(3.0), None, None)
        .expect("set on the picture");

    let Some(MirrorValue::Bytes(seen)) = tx.get(&mirror, 2, "pixels") else {
        panic!("the tick reads the picture's pixels");
    };
    assert!(
        std::sync::Arc::ptr_eq(seen, &pixels),
        "the overlay's copy of the node shares the pixels"
    );
    assert_eq!(tx.get(&mirror, 2, "x"), Some(&MirrorValue::Double(3.0)));
}

#[test]
fn a_transactions_own_writes_are_visible_to_its_reads() {
    // F23/F24 of node-core.md: reads inside a tick see the writes of that tick.
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();

    tx.new_node(&mirror, 20, "Canvas").expect("fresh id");
    tx.insert(&mirror, 20, 3, 0).expect("insert under b");
    tx.set(&mirror, 20, "opacity", MirrorValue::Double(0.75), None, None)
        .expect("set on new node");

    assert_eq!(tx.node(&mirror, 20).expect("new node visible").class, "Canvas");
    assert_eq!(tx.node(&mirror, 20).expect("visible").parent, 3);
    assert_eq!(tx.node(&mirror, 3).expect("b visible").children, vec![20]);
    assert_eq!(tx.get(&mirror, 20, "opacity"), Some(&MirrorValue::Double(0.75)));
    // The base is untouched by the overlay.
    assert!(mirror.node(20).is_none());
    assert_eq!(children(&mirror, 3), Vec::<NodeId>::new());
}

#[test]
fn destroy_returns_the_subtree_and_hides_it_from_later_reads() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();

    let mut removed = tx.destroy(&mirror, 2).expect("node 2 exists").removed;
    removed.sort_unstable();

    assert_eq!(removed, vec![4]);
    assert!(tx.node(&mirror, 2).is_none());
    assert!(tx.node(&mirror, 4).is_none());
    assert_eq!(tx.node(&mirror, 1).expect("root").children, vec![3]);
    assert_eq!(
        tx.call(
            &mirror,
            4,
            "measure",
            Vec::new(),
            1,
            gnoblin_secret::SecretText::default()
        ),
        Err(TxError::UnknownNode(4))
    );
}

#[test]
fn destroy_nils_the_references_to_the_subtree_and_names_them_without_sending_ops() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    // Node 3 points at the doomed node 4 and at the survivor 1; node 2 (doomed) points at 3.
    tx.set(&mirror, 3, "source", MirrorValue::Node(4), None, None)
        .expect("3 exists");
    tx.set(&mirror, 3, "focus", MirrorValue::Node(1), None, None)
        .expect("3 exists");
    tx.set(&mirror, 2, "source", MirrorValue::Node(3), None, None)
        .expect("2 exists");
    let writes = tx.ops().len();

    let destroyed = tx.destroy(&mirror, 2).expect("node 2 exists");

    assert_eq!(destroyed.cleared, vec![(3, "source".to_owned())]);
    assert_eq!(tx.get(&mirror, 3, "source"), Some(&MirrorValue::Node(NIL)));
    assert_eq!(tx.get(&mirror, 3, "focus"), Some(&MirrorValue::Node(1)));
    // Only the destroy is sent: the compositor clears the references itself.
    assert_eq!(tx.ops().len(), writes + 1);
}

#[test]
fn destroy_nils_references_held_by_untouched_base_nodes_too() {
    let nodes = [
        snap(1, NIL, 0, "node"),
        snap(2, 1, 0, "node"),
        SnapshotNode {
            props: vec![("source".to_owned(), MirrorValue::Node(2))],
            ..snap(3, 1, 1, "node")
        },
    ];
    let mirror = TreeMirror::from_snapshot(7, 1, 5, &nodes).expect("snapshot builds");
    let mut tx = TxBuilder::new();

    let destroyed = tx.destroy(&mirror, 2).expect("node 2 exists");

    assert_eq!(destroyed.cleared, vec![(3, "source".to_owned())]);
    assert_eq!(tx.get(&mirror, 3, "source"), Some(&MirrorValue::Node(NIL)));
    assert_eq!(
        mirror.value(3, "source"),
        Some(&MirrorValue::Node(2)),
        "the base is untouched"
    );
}

#[test]
fn what_a_sent_transaction_wrote_is_read_by_the_next_builder_until_the_mirror_says_so() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    tx.new_node(&mirror, 20, "node").expect("a new id");
    tx.insert(&mirror, 20, 3, 0).expect("20 goes under 3");
    tx.insert(&mirror, 4, 3, 1).expect("4 moves under 3");
    tx.set(&mirror, 2, "opacity", MirrorValue::Double(0.25), None, None)
        .expect("2 exists");

    // The next tick reads it all, though the mirror holds none of it yet.
    let mut next = TxBuilder::seeded(tx.sent(&mirror));
    next.refresh(&mirror);
    assert_eq!(next.children(&mirror, 3).expect("3 exists"), [20, 4]);
    assert_eq!(next.children(&mirror, 2).expect("2 exists"), Vec::<NodeId>::new());
    assert_eq!(next.node(&mirror, 4).expect("4 exists").parent, 3);
    assert_eq!(next.node(&mirror, 20).expect("20 is read").parent, 3);
    assert_eq!(next.get(&mirror, 2, "opacity"), Some(&MirrorValue::Double(0.25)));
    assert!(next.ops().is_empty(), "nothing is sent again");

    // A child the compositor destroyed meanwhile is not listed.
    let mut moved = base_mirror();
    moved
        .apply_changes(
            6,
            &[MirrorChange {
                removed: vec![4],
                ..change(MirrorChangeKind::Destroyed, 4)
            }],
        )
        .expect("the batch applies");
    next.refresh(&moved);
    assert_eq!(next.children(&moved, 3).expect("3 exists"), [20]);

    // Answered: the mirror says what is so.
    next.settle();
    assert_eq!(next.children(&moved, 3).expect("3 exists"), Vec::<NodeId>::new());
    assert_eq!(next.get(&moved, 2, "opacity"), None);
}

#[test]
fn a_write_that_was_refused_and_forgotten_reads_as_the_mirror_holds_it() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    tx.set(&mirror, 2, "opacity", MirrorValue::Double(0.25), None, None)
        .expect("2 exists");
    tx.set(&mirror, 2, "x", MirrorValue::Double(9.0), None, None)
        .expect("2 exists");
    let mut next = TxBuilder::seeded(tx.sent(&mirror));
    assert_eq!(next.get(&mirror, 2, "opacity"), Some(&MirrorValue::Double(0.25)));

    // The compositor refused the transaction and the plugin will not send `opacity` again: it reads as the mirror has
    // it, and the write that is still to be sent is still read as written.
    next.forget_write(2, "opacity");
    next.refresh(&mirror);
    assert_eq!(next.get(&mirror, 2, "opacity"), None);
    assert_eq!(next.get(&mirror, 2, "x"), Some(&MirrorValue::Double(9.0)));
    next.forget_write(2, "x");
    assert_eq!(next.get(&mirror, 2, "x"), None);
}

/// A transaction that cannot be sent (the one before it is in flight) leaves its writes pending in the builder, and the
/// copies of the nodes they touch with them. The compositor writes properties of its own on those nodes in the
/// meantime, and the next tick's read of one is the compositor's word, not the copy's: a plugin that read the copy's
/// `decoration` after the batch that changed it decided from a value that was no longer so.
#[test]
fn a_node_with_pending_writes_shows_what_the_compositor_wrote_natively_since_the_copy_was_made() {
    let mut mirror = base_mirror();
    let mut native = change(MirrorChangeKind::Set, 2);
    native.key = "decoration".to_owned();
    native.value = Some(MirrorValue::Text("client".to_owned()));
    mirror
        .apply_changes(6, &[native.clone()])
        .expect("the first batch applies");

    // The plugin writes node 2 and destroys its child 4; both stay pending, so the builder holds a copy of node 2 that
    // says `client`.
    let mut tx = TxBuilder::new();
    tx.set(&mirror, 2, "y", MirrorValue::Double(5.0), None, None)
        .expect("2 exists");
    tx.destroy(&mirror, 4).expect("4 exists");
    assert_eq!(
        tx.get(&mirror, 2, "decoration"),
        Some(&MirrorValue::Text("client".to_owned()))
    );

    // The compositor changes it, and the transaction that was in flight is answered.
    native.value = Some(MirrorValue::Text("server".to_owned()));
    mirror.apply_changes(7, &[native]).expect("the second batch applies");
    tx.settle();
    tx.refresh(&mirror);

    assert_eq!(
        tx.get(&mirror, 2, "decoration"),
        Some(&MirrorValue::Text("server".to_owned())),
        "the compositor's word, not the copy's"
    );
    assert_eq!(
        tx.get(&mirror, 2, "y"),
        Some(&MirrorValue::Double(5.0)),
        "what the plugin wrote and has not sent still reads as written"
    );
    assert!(tx.node(&mirror, 4).is_none(), "and the pending destroy still holds");
    assert_eq!(tx.ops().len(), 2, "nothing was added to what is sent");
}

#[test]
fn a_write_to_a_node_the_tree_does_not_have_is_refused_locally() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    assert_eq!(
        tx.set(&mirror, 99, "x", MirrorValue::Double(1.0), None, None),
        Err(TxError::UnknownNode(99))
    );
    assert!(tx.ops().is_empty());
}

#[test]
fn inserting_a_node_under_its_own_descendant_is_refused() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    assert_eq!(tx.insert(&mirror, 2, 4, 0), Err(TxError::Cycle(2)));
}

#[test]
fn the_root_cannot_be_destroyed() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    assert_eq!(tx.destroy(&mirror, 1), Err(TxError::Root(1)));
}

#[test]
fn the_transaction_carries_the_ops_and_the_serials() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    tx.new_node(&mirror, 20, "Node").expect("fresh id");
    tx.set(
        &mirror,
        20,
        "name",
        MirrorValue::Text("a".to_owned()),
        Some(0.2),
        Some(vec![0.0, 1.0]),
    )
    .expect("set");
    let transaction = tx.into_transaction(&mirror, 6);

    assert_eq!(transaction.base_serial, 5);
    assert_eq!(transaction.serial, 6);
    assert_eq!(transaction.ops.len(), 2);
    assert!(matches!(transaction.ops[0], TxOp::New { id: 20, .. }));
}

#[test]
fn a_reattach_rebuilds_the_mirror_from_a_fresh_snapshot() {
    // After a gap the old mirror is discarded: nothing from it survives into the new one.
    let mut mirror = base_mirror();
    let mut set = change(MirrorChangeKind::Set, 2);
    set.key = "opacity".to_owned();
    set.value = Some(MirrorValue::Double(0.5));
    mirror.apply_changes(6, &[set]).expect("batch applies");
    assert!(mirror.value(2, "opacity").is_some());

    let mut builder = SnapshotBuilder::new(Attached {
        epoch: 8,
        root: 1,
        serial: 9,
    });
    let fresh = builder
        .chunk(9, 0, true, vec![snap(1, NIL, 0, "node"), snap(5, 1, 0, "node")])
        .expect("snapshot")
        .expect("finished");

    assert_eq!(fresh.epoch(), 8);
    assert_eq!(fresh.serial(), 9);
    assert!(fresh.node(2).is_none());
    assert!(fresh.value(2, "opacity").is_none());
    assert_eq!(children(&fresh, 1), vec![5]);
}

#[test]
fn a_mirror_that_applies_the_same_script_twice_dumps_identically() {
    let run = || {
        let mut mirror = base_mirror();
        let mut created = change(MirrorChangeKind::Created, 30);
        created.class = "node".to_owned();
        let mut parented = change(MirrorChangeKind::Parented, 30);
        parented.parent = 1;
        parented.index = 0;
        let mut set = change(MirrorChangeKind::Set, 30);
        set.key = "width".to_owned();
        set.value = Some(MirrorValue::Double(12.5));
        mirror.apply_changes(6, &[created, parented, set]).expect("batch");
        mirror.dump()
    };
    assert_eq!(run(), run());
}

/// A parentless window W(5) and a plugin node P(6) under the root(1).
fn window_and_plugin_mirror() -> TreeMirror {
    let nodes = [
        snap(1, NIL, 0, "node"),
        snap(5, NIL, 0, "window"),
        snap(6, 1, 0, "node"),
    ];
    TreeMirror::from_snapshot(7, 1, 5, &nodes).expect("snapshot builds")
}

fn parented(node: NodeId, parent: NodeId, index: i64) -> MirrorChange {
    MirrorChange {
        parent,
        index,
        ..change(MirrorChangeKind::Parented, node)
    }
}

#[test]
fn a_parented_batch_places_a_parentless_window_under_its_plugin_node() {
    let mut mirror = window_and_plugin_mirror();
    assert_eq!(mirror.node(5).expect("window").parent, NIL);
    let applied = mirror.apply_changes(6, &[parented(5, 6, 0)]).expect("batch applies");
    assert_eq!(applied, MirrorApplied::MirrorApplied);
    assert_eq!(mirror.node(5).expect("window").parent, 6);
    assert_eq!(children(&mirror, 6), vec![5]);
    assert_eq!(mirror.serial(), 6);
}

#[test]
fn the_echo_of_the_authors_own_transaction_is_applied_not_ignored() {
    // The author's transaction was sent at serial 6, so its echo carries serial 6 > mirror
    // serial 5: it must be applied, never reported as stale.
    let mut mirror = window_and_plugin_mirror();
    let applied = mirror.apply_changes(6, &[parented(5, 6, 0)]).expect("echo applies");
    assert_eq!(applied, MirrorApplied::MirrorApplied);
    assert_eq!(mirror.serial(), 6);
}

#[test]
fn a_replayed_parented_batch_leaves_the_window_listed_once() {
    let mut mirror = window_and_plugin_mirror();
    mirror.apply_changes(6, &[parented(5, 6, 0)]).expect("first applies");
    assert_eq!(
        mirror.apply_changes(6, &[parented(5, 6, 0)]).expect("replay is stale"),
        MirrorApplied::Ignored
    );
    assert_eq!(children(&mirror, 6), vec![5]);
}

#[test]
fn a_pending_insert_and_its_echo_do_not_double_apply_the_window() {
    // The builder holds the insert until the echo arrives; the committed view must list W once.
    let mut mirror = window_and_plugin_mirror();
    let mut tx = TxBuilder::default();
    tx.insert(&mirror, 5, 6, 0).expect("the insert is accepted locally");
    assert_eq!(tx.children(&mirror, 6), Some(&[5][..]));
    assert_eq!(children(&mirror, 6), Vec::<NodeId>::new());
    mirror.apply_changes(6, &[parented(5, 6, 0)]).expect("echo applies");
    assert_eq!(children(&mirror, 6), vec![5]);
}

#[test]
fn debug_of_a_retired_call_never_shows_its_text() {
    const SECRET: &str = "hunter2-never-print-me";
    let op = TxOp::Call {
        node: 5,
        method: "claim".to_owned(),
        args: vec![7],
        token: 1,
        text: gnoblin_secret::SecretText::new(SECRET),
    };
    let transaction = gnoblin_tree_client::tree_mirror::TreeTx {
        base_serial: 1,
        serial: 2,
        ops: vec![op.clone()],
    };
    for rendering in [
        format!("{op:?}"),
        format!("{op:#?}"),
        format!("{transaction:?}"),
        format!("{transaction:#?}"),
    ] {
        assert!(
            !rendering.contains(SECRET),
            "a Debug form shows the call text: {rendering}"
        );
    }
}

/// The ops a transaction holds for `key` of `node`, as the values they carry.
fn sent_values(tx: TxBuilder, mirror: &TreeMirror, node: NodeId, key: &str) -> Vec<MirrorValue> {
    tx.into_transaction(mirror, 6)
        .ops
        .into_iter()
        .filter_map(|op| match op {
            TxOp::Set {
                node: n, key: k, value, ..
            } if n == node && k == key => Some(value),
            _ => None,
        })
        .collect()
}

#[test]
fn a_size_is_written_in_whole_pixels_rounded_to_the_nearest() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    for (key, written) in [
        ("width", 1000.0 / 3.0),
        ("height", 250.5),
        ("width", 250.49),
        ("height", -12.0),
        ("width", -0.4),
        ("height", 400.0),
    ] {
        tx.set(&mirror, 4, key, MirrorValue::Double(written), None, None)
            .expect("set on a node the tree has");
    }
    let sent = sent_values(tx, &mirror, 4, "width");
    assert_eq!(
        sent,
        [
            MirrorValue::Double(333.0),
            MirrorValue::Double(250.0),
            MirrorValue::Double(0.0)
        ],
        "the widths 1000/3, 250.49 and -0.4 go whole, and a negative becomes zero"
    );
    let mut tx = TxBuilder::new();
    for written in [250.5, -12.0, 400.0] {
        tx.set(&mirror, 4, "height", MirrorValue::Double(written), None, None)
            .expect("set");
    }
    assert_eq!(
        sent_values(tx, &mirror, 4, "height"),
        [
            MirrorValue::Double(251.0),
            MirrorValue::Double(0.0),
            MirrorValue::Double(400.0)
        ],
        "a half goes up, a negative becomes zero, a whole size stays"
    );
}

#[test]
fn a_size_the_builder_rounded_reads_back_rounded_and_an_animated_one_is_rounded_to_its_target() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    tx.set(&mirror, 4, "width", MirrorValue::Double(1000.0 / 3.0), None, None)
        .expect("set");
    assert_eq!(
        tx.get(&mirror, 4, "width"),
        Some(&MirrorValue::Double(333.0)),
        "the plugin reads what the compositor will hold"
    );
    tx.set(
        &mirror,
        4,
        "height",
        MirrorValue::Double(99.6),
        Some(0.2),
        Some(vec![0.0, 1.0]),
    )
    .expect("animated set");
    let ops = tx.into_transaction(&mirror, 6).ops;
    assert!(
        matches!(
            ops.last(),
            Some(TxOp::Set { key, value: MirrorValue::Double(100.0), seconds: Some(_), .. }) if key == "height"
        ),
        "{ops:?}"
    );
}

#[test]
fn only_a_size_is_rounded_a_position_and_a_non_finite_number_go_as_written() {
    let mirror = base_mirror();
    let mut tx = TxBuilder::new();
    tx.set(&mirror, 4, "x", MirrorValue::Double(10.5), None, None)
        .expect("x");
    tx.set(&mirror, 4, "y", MirrorValue::Double(-3.25), None, None)
        .expect("y");
    tx.set(&mirror, 4, "opacity", MirrorValue::Double(0.75), None, None)
        .expect("opacity");
    tx.set(&mirror, 4, "width", MirrorValue::Double(f64::NAN), None, None)
        .expect("a width that is not a number is the compositor's to refuse");
    let ops = tx.into_transaction(&mirror, 6).ops;
    let value_of = |wanted: &str| {
        ops.iter().find_map(|op| match op {
            TxOp::Set { key, value, .. } if key == wanted => Some(value.clone()),
            _ => None,
        })
    };
    assert_eq!(value_of("x"), Some(MirrorValue::Double(10.5)));
    assert_eq!(value_of("y"), Some(MirrorValue::Double(-3.25)));
    assert_eq!(value_of("opacity"), Some(MirrorValue::Double(0.75)));
    assert!(matches!(value_of("width"), Some(MirrorValue::Double(width)) if width.is_nan()));
}
