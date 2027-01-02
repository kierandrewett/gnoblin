//! A `buffer`'s `pixels` is one picture a plugin rendered: the tree takes one that decodes, at any size up to the core
//! ABI's cap, refuses one that does not, echoes it without its rows and damages what it says changed.

mod common;

use common::tree_hash;
use gnoblin_core_abi as abi;
use gnoblin_render::scene_ids::{Actor, COMPOSITOR_ID_BASE};
use gnoblin_render::transaction::{
    ClassInfo, Code, MAX_BYTES, PropertyInfo, TreeChange, TreeOp, TreeTransaction, TreeValue, ValueType,
    validate_and_apply,
};
use gnoblin_render::{Effects, FilterParams, NodeSpec, OutputId, Pass, PixelsUpdate, Scene, ShaderPass, Shadow};
use gnoblin_types::{Color, NodeId, Rect, Vec3};

/// The schema: a `buffer` with `pixels` and a `node` with a bytes property that is not a picture.
struct Table;

impl ClassInfo for Table {
    fn has_class(&self, class: &str) -> bool {
        matches!(class, "buffer" | "node")
    }

    fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
        let kind = match (class, key) {
            ("buffer", "pixels") | ("node", "blob") => ValueType::Bytes,
            ("buffer" | "node", "width" | "height") => ValueType::Double,
            ("buffer", "label" | "placement") => ValueType::Text,
            _ => return None,
        };
        Some(PropertyInfo {
            kind,
            readonly: false,
            animated: false,
        })
    }

    fn has_method(&self, _class: &str, _method: &str) -> bool {
        false
    }
}

fn id(raw: u64) -> NodeId {
    NodeId::new(raw)
}

fn scene() -> Scene {
    let mut scene = Scene::new();
    let root = id(COMPOSITOR_ID_BASE | 1);
    scene
        .insert(root, NodeSpec::new(Rect::new(0, 0, 100, 100)))
        .expect("the root");
    scene.set_class(root, Some("node".into())).expect("the root's class");
    scene.set_root(Some(root)).expect("the root is named");
    scene.set_output(OutputId::new(0), Rect::new(0, 0, 100, 100));
    scene
}

/// Makes a buffer of `width` by `height` logical pixels at (10, 20) under the root.
fn make(raw: u64, width: f64, height: f64) -> Vec<TreeOp> {
    vec![
        TreeOp::New {
            class: "buffer".into(),
            id: id(raw),
        },
        TreeOp::Insert {
            node: id(raw),
            parent: id(COMPOSITOR_ID_BASE | 1),
            index: None,
        },
        set(raw, "width", TreeValue::Double(width)),
        set(raw, "height", TreeValue::Double(height)),
    ]
}

fn set(node: u64, key: &str, value: TreeValue) -> TreeOp {
    TreeOp::Set {
        node: id(node),
        key: key.into(),
        value,
        timing: None,
    }
}

/// A `pixels` value: the header, `damage` and `width * height` pixels of `fill`.
fn picture(width: u32, height: u32, damage: &[[u32; 4]], fill: u8) -> Vec<u8> {
    let mut bytes: Vec<u8> = [abi::BUFFER_MAGIC, width, height, damage.len() as u32]
        .into_iter()
        .chain(damage.iter().flatten().copied())
        .flat_map(u32::to_le_bytes)
        .collect();
    bytes.resize(bytes.len() + width as usize * height as usize * 4, fill);
    bytes
}

fn apply(scene: &mut Scene, ops: Vec<TreeOp>) -> Result<Vec<TreeChange>, Code> {
    validate_and_apply(scene, &Table, Actor::Plugin, TreeTransaction::new(ops))
        .map(|applied| applied.changes)
        .map_err(|refusal| refusal.code)
}

#[test]
fn a_picture_is_kept_whole_and_echoed_without_its_rows() {
    let mut scene = scene();
    let mut ops = make(10, 4.0, 2.0);
    let bytes = picture(8, 4, &[], 7);
    ops.push(set(10, "pixels", TreeValue::Bytes(bytes.clone())));
    let changes = apply(&mut scene, ops).expect("applies");
    let header = bytes[..abi::BUFFER_HEADER_LEN as usize].to_vec();
    assert!(changes.iter().any(|change| matches!(
        change,
        TreeChange::Set { node, key, value: TreeValue::Bytes(echoed) } if *node == id(10) && key == "pixels" && *echoed == header
    )));
    assert_eq!(
        scene.pixels(id(10)),
        Some(bytes.as_slice()),
        "the scene draws the whole picture"
    );
    assert_eq!(
        scene.bytes(id(10), "pixels"),
        Some(header.as_slice()),
        "a snapshot reads the header"
    );
}

#[test]
fn a_picture_is_handed_over_once_and_the_scene_keeps_no_copy_of_it() {
    let mut scene = scene();
    let mut ops = make(10, 4.0, 2.0);
    let bytes = picture(8, 4, &[[1, 1, 2, 2]], 7);
    ops.push(set(10, "pixels", TreeValue::Bytes(bytes.clone())));
    apply(&mut scene, ops).expect("applies");
    assert_eq!(
        scene.take_pixels(id(10)),
        PixelsUpdate::Picture(bytes.clone()),
        "the whole picture, damage and rows"
    );
    assert_eq!(scene.pixels(id(10)), None, "nothing is held once it was taken");
    assert_eq!(
        scene.take_pixels(id(10)),
        PixelsUpdate::Unchanged,
        "and it is taken once"
    );
    let header_and_damage = bytes[..bytes.len() - 8 * 4 * 4].to_vec();
    assert_eq!(
        scene.bytes(id(10), "pixels"),
        Some(header_and_damage.as_slice()),
        "a snapshot still reads the header and the damage"
    );
    assert_eq!(
        scene.take_pixels(id(99)),
        PixelsUpdate::Unchanged,
        "an unknown node has none"
    );
}

#[test]
fn a_cleared_picture_is_handed_over_as_cleared() {
    let mut scene = scene();
    let mut ops = make(10, 4.0, 2.0);
    ops.push(set(10, "pixels", TreeValue::Bytes(picture(4, 2, &[], 3))));
    apply(&mut scene, ops).expect("applies");
    let _ = scene.take_pixels(id(10));
    apply(&mut scene, vec![set(10, "pixels", TreeValue::Bytes(Vec::new()))]).expect("empty shows nothing");
    assert_eq!(scene.take_pixels(id(10)), PixelsUpdate::Cleared);
    assert_eq!(scene.take_pixels(id(10)), PixelsUpdate::Unchanged);
}

#[test]
fn a_same_size_picture_still_damages_only_what_it_names_after_the_rows_were_taken() {
    let mut scene = scene();
    let mut ops = make(10, 20.0, 10.0);
    ops.push(set(10, "pixels", TreeValue::Bytes(picture(40, 20, &[], 1))));
    apply(&mut scene, ops).expect("applies");
    let _ = scene.take_damage();
    let _ = scene.take_pixels(id(10));
    apply(
        &mut scene,
        vec![set(10, "pixels", TreeValue::Bytes(picture(40, 20, &[[4, 2, 8, 6]], 2)))],
    )
    .expect("applies");
    let damage = scene.take_damage();
    let rects: Vec<Rect> = damage.outputs.iter().flat_map(|output| output.rects.clone()).collect();
    assert_eq!(
        rects,
        vec![Rect::new(2, 1, 4, 3)],
        "the size the last picture had is read from what the tree echoes, not from rows the scene no longer holds"
    );
}

#[test]
fn a_picture_may_be_larger_than_other_bytes_and_not_larger_than_the_cap() {
    let mut scene = scene();
    let mut ops = make(10, 100.0, 100.0);
    // 600 by 600 is 1.4 MB: over the cap of every other byte value.
    let large = picture(600, 600, &[], 1);
    assert!(large.len() > MAX_BYTES);
    ops.push(set(10, "pixels", TreeValue::Bytes(large)));
    apply(&mut scene, ops).expect("a picture over MAX_BYTES is taken");
    let blob = vec![0u8; MAX_BYTES + 1];
    assert_eq!(
        apply(
            &mut scene,
            vec![set(COMPOSITOR_ID_BASE | 1, "blob", TreeValue::Bytes(blob))]
        ),
        Err(Code::TooLarge),
        "any other byte value keeps its cap"
    );
    let too_large = picture(abi::BUFFER_MAX_SIDE, 1100, &[], 0);
    assert!(too_large.len() as u64 > abi::BUFFER_MAX_BYTES);
    assert_eq!(
        apply(&mut scene, vec![set(10, "pixels", TreeValue::Bytes(too_large))]),
        Err(Code::TooLarge)
    );
}

#[test]
fn a_value_that_is_not_a_picture_is_refused_and_the_buffer_keeps_its_picture() {
    let mut scene = scene();
    let mut ops = make(10, 4.0, 2.0);
    let kept = picture(4, 2, &[], 3);
    ops.push(set(10, "pixels", TreeValue::Bytes(kept.clone())));
    apply(&mut scene, ops).expect("applies");
    let mut short = picture(4, 2, &[], 3);
    short.pop();
    for bad in [b"not a picture".to_vec(), short, picture(4, 2, &[[3, 0, 2, 1]], 0)] {
        assert_eq!(
            apply(&mut scene, vec![set(10, "pixels", TreeValue::Bytes(bad))]),
            Err(Code::BadValue)
        );
    }
    assert_eq!(scene.pixels(id(10)), Some(kept.as_slice()));
    apply(&mut scene, vec![set(10, "pixels", TreeValue::Bytes(Vec::new()))]).expect("empty shows nothing");
    assert_eq!(scene.pixels(id(10)), None);
}

#[test]
fn a_picture_of_the_same_size_damages_only_what_it_names() {
    let mut scene = scene();
    // 20 by 10 logical pixels at the root's origin, drawn from a picture of twice that.
    let mut ops = make(10, 20.0, 10.0);
    ops.push(set(10, "pixels", TreeValue::Bytes(picture(40, 20, &[], 1))));
    apply(&mut scene, ops).expect("applies");
    let _ = scene.take_damage();

    apply(
        &mut scene,
        vec![set(10, "pixels", TreeValue::Bytes(picture(40, 20, &[[4, 2, 8, 6]], 2)))],
    )
    .expect("applies");
    let damage = scene.take_damage();
    let rects: Vec<Rect> = damage.outputs.iter().flat_map(|output| output.rects.clone()).collect();
    assert_eq!(rects, vec![Rect::new(2, 1, 4, 3)], "the damage, in logical pixels");

    apply(
        &mut scene,
        vec![set(10, "pixels", TreeValue::Bytes(picture(20, 10, &[[0, 0, 1, 1]], 3)))],
    )
    .expect("applies");
    let damage = scene.take_damage();
    let rects: Vec<Rect> = damage.outputs.iter().flat_map(|output| output.rects.clone()).collect();
    assert_eq!(
        rects,
        vec![Rect::new(0, 0, 20, 10)],
        "a new size damages the whole buffer"
    );
}

#[test]
fn writing_pixels_bumps_the_revision_even_to_the_same_picture() {
    let mut scene = scene();
    apply(&mut scene, make(10, 20.0, 10.0)).expect("applies");
    assert_eq!(scene.content_revision(id(10)), Some(0));
    apply(
        &mut scene,
        vec![set(10, "pixels", TreeValue::Bytes(picture(20, 10, &[], 7)))],
    )
    .expect("applies");
    assert_eq!(scene.content_revision(id(10)), Some(1));
    assert!(scene.take_dirty().contains(&id(10)), "a view of the buffer must redraw");
    // The same picture again is a new revision: the compositor does not compare pictures.
    apply(
        &mut scene,
        vec![set(10, "pixels", TreeValue::Bytes(picture(20, 10, &[], 7)))],
    )
    .expect("applies");
    assert_eq!(scene.content_revision(id(10)), Some(2));
}

#[test]
fn a_buffer_is_placed_in_the_frame_over_the_window_or_under_it_and_a_word_that_is_none_of_them_is_refused() {
    let mut scene = scene();
    apply(&mut scene, make(10, 20.0, 10.0)).expect("applies");
    assert_eq!(
        scene.behind(id(10)),
        Some(false),
        "a buffer is in front of its parent until it says"
    );
    assert_eq!(scene.framed(id(10)), Some(true), "and part of its window's frame");

    for (word, behind, framed) in [("under", true, false), ("over", false, false), ("frame", false, true)] {
        apply(&mut scene, vec![set(10, "placement", TreeValue::Text(word.into()))]).expect("applies");
        assert_eq!(scene.behind(id(10)), Some(behind), "{word}");
        assert_eq!(scene.framed(id(10)), Some(framed), "{word}");
        assert_eq!(
            scene.text(id(10), "placement"),
            Some(word),
            "the tree keeps what it was told"
        );
    }

    let before = tree_hash(&scene);
    let refusal = apply(
        &mut scene,
        vec![set(10, "placement", TreeValue::Text("sideways".into()))],
    )
    .expect_err("a placement that is not one of the three is refused");
    assert_eq!(refusal, Code::BadValue);
    assert_eq!(tree_hash(&scene), before, "the buffer keeps its placement");
}

/// A 60 by 40 buffer under the root that has been given a 120 by 80 picture and whose damage was taken, with `pass` as its
/// only effect; then a same-size picture that names one 16 by 12 rectangle of it. Returns the damage that second write
/// left on the output.
fn damage_of_a_partial_write_through(pass: Pass) -> Vec<Rect> {
    let mut scene = scene();
    let mut ops = make(10, 60.0, 40.0);
    ops.push(set(10, "pixels", TreeValue::Bytes(picture(120, 80, &[], 1))));
    apply(&mut scene, ops).expect("applies");
    let mut effects = Effects::new();
    effects.push(pass).expect("the pass");
    scene.set_effects(id(10), effects).expect("effects");
    let _ = scene.take_damage();
    let _ = scene.take_pixels(id(10));
    apply(
        &mut scene,
        vec![set(
            10,
            "pixels",
            TreeValue::Bytes(picture(120, 80, &[[60, 40, 16, 12]], 2)),
        )],
    )
    .expect("applies");
    scene
        .take_damage()
        .outputs
        .iter()
        .flat_map(|output| output.rects.clone())
        .collect()
}

#[test]
fn a_partial_write_through_a_blur_damages_the_rectangle_grown_by_how_far_the_blur_reads() {
    let filter = Pass::Filter(FilterParams {
        blur: 6.0,
        ..FilterParams::IDENTITY
    });
    assert_eq!(
        damage_of_a_partial_write_through(filter),
        // The rectangle is (30, 20, 8, 6) in the node; a blur of radius 6 reads and spills 12 pixels each way.
        vec![Rect::new(18, 8, 32, 30)],
        "the damage is the rectangle with the blur's reach around it, not the whole node"
    );
}

#[test]
fn a_partial_write_through_a_pass_that_reads_in_place_damages_only_the_rectangle() {
    let shadow = Pass::Shadow(Shadow {
        offset: Vec3::new(0.0, 0.0, 0.0),
        blur: 8.0,
        spread: 0.0,
        opacity: 0.5,
        color: Color::BLACK,
        frame: false,
        inset: false,
    });
    assert_eq!(
        damage_of_a_partial_write_through(shadow),
        vec![Rect::new(30, 20, 8, 6)],
        "a shadow follows the node's shape, not its pixels"
    );
}

#[test]
fn a_partial_write_through_a_shader_damages_the_whole_node() {
    let shader = Pass::Shader(ShaderPass::new("fn shade() {}", &[], false));
    assert_eq!(
        damage_of_a_partial_write_through(shader),
        vec![Rect::new(0, 0, 60, 40)],
        "a shader samples where it likes, so no rectangle bounds what it changes"
    );
}

#[test]
fn a_picture_the_tree_applies_moves_into_the_scene_and_on_to_the_composer_without_a_copy() {
    let mut scene = scene();
    let mut ops = make(10, 4.0, 2.0);
    let bytes = picture(8, 4, &[[1, 1, 2, 2]], 7);
    let rows = bytes.as_ptr();
    ops.push(set(10, "pixels", TreeValue::Bytes(bytes)));
    apply(&mut scene, ops).expect("applies");
    assert_eq!(
        scene.pixels(id(10)).map(<[u8]>::as_ptr),
        Some(rows),
        "the scene holds the buffer the transaction carried: a copy of a supersampled picture is up to 56 MiB"
    );
    let PixelsUpdate::Picture(taken) = scene.take_pixels(id(10)) else {
        panic!("the picture is handed over");
    };
    assert_eq!(taken.as_ptr(), rows, "and the composer is handed that buffer too");
}
