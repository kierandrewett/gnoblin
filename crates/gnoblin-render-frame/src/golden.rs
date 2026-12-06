//! Golden pixels for what a node's `effects` list and its colour properties draw, shared by every renderer.
//!
//! Each case below is one small fixed scene. A renderer draws it and [`check`] compares every pixel with a picture
//! checked in under `tests/golden/`, so a change to a blur kernel, a shadow falloff, a tint or the group-opacity rule
//! shows as a diff in a file, not as a probe that happens to still hold. The two GPU renderers draw the same cases
//! against the same files: a case one of them draws differently is a disagreement settled by the design
//! (`gnoblin-render-vulkan/DESIGN.md`, section 6), not by whichever picture is newer.
//!
//! A golden is text, one row of the picture a line and one pixel a word of eight hex digits (`rrggbbaa`), so a diff can
//! be read. A pixel matches within the case's own tolerance on every channel: one rounding step of one driver differs
//! from another's, and the check is for the effect, not for one driver's arithmetic.
//!
//! `GNOBLIN_UPDATE_GOLDEN=gles` or `=vulkan` writes the files from that renderer (the name [`check_all`] is given,
//! compared without regard to case) and does not compare. The first renderer to draw a new case writes it; the other
//! must match it. Read the diff before committing it.
//!
//! Each case also has probes: statements about the picture that hold whatever the golden says (the window's colour
//! under a tint, a shadow darker than the backdrop). They run on every picture, including the one a renderer is about to
//! write, so a wrong golden written by the first renderer to draw a case is caught.
//!
//! The software renderer computes blur, shadow, border and background on the CPU, so a case marked `software` is checked
//! against its picture as well. A case it draws differently, or not at all, is marked `false` with the reason beside it.
//!
//! The reference models the renderers' own tests share live here too, so a renderer is checked against one model and not
//! a copy: [`reference_blur`] over [`edge_backdrop`] for the backdrop blur, and [`grade_palette`], [`PARITY_GRADES`] and
//! [`graded_levels`] for the shader grade against [`grade::apply`].
//!
//! [`check_stretched_pictures`] holds every renderer to how a `buffer` node's picture ([`SurfaceSource::Picture`]) is
//! stretched over its node: by probes and not a golden file, because the rule is exact (full strength to sharp edges,
//! a transparent edge left transparent) and the scenes are the size of an output.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use gnoblin_render::{BlurParams, Border, Effects, FilterParams, Pass, Shadow, Vec3};
use gnoblin_types::{Color, Rect, RectF, Size};
use smithay::utils::Transform;

use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;

use crate::colour::{ColourTransform, ImageDescription, Primaries, TransferFunction};
use crate::frame::{ClientBuffer, Layer, OutputFrame, Solid, Surface, SurfaceSource};
use crate::geometry::TextureMap;
use crate::grade::{self, Grade};
use crate::image::Image;
use crate::shm_client::{BufferSpec, ShmClient};

/// The tolerance of a case whose pixels are shapes and flat colour.
pub const SHAPE_TOLERANCE: u8 = 3;
/// The tolerance of a case that blurs: two drivers round bilinear taps differently.
pub const BLUR_TOLERANCE: u8 = 4;
/// The size of every golden scene, in pixels.
pub const SIZE: Size = Size::new(32, 24);
/// Where the window sits in every scene.
pub const WINDOW: Rect = Rect::new(8, 7, 16, 9);

/// The window's own picture: orange with a lighter top row, so a crop or a flip shows.
fn window_picture() -> Arc<Image> {
    let mut data = Vec::new();
    for row in 0..9u8 {
        for _ in 0..16 {
            data.extend_from_slice(if row == 0 {
                &[250, 190, 90, 255]
            } else {
                &[230, 120, 30, 255]
            });
        }
    }
    Arc::new(Image::new(Size::new(16, 9), 64, data).expect("an image that holds its rows"))
}

/// What the scenes draw over: a blue half beside a pale half, so a blur has an edge to soften and a shadow a
/// background to darken.
fn backdrop() -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, SIZE.width, SIZE.height));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(0, 0, 16, SIZE.height),
        Color::from_rgba8(30, 60, 160, 255),
    )));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(16, 0, 16, SIZE.height),
        Color::from_rgba8(240, 230, 210, 255),
    )));
    frame
}

/// The window layer, with `effects`, `tint` and group `opacity`.
fn window(effects: Effects, tint: Color, opacity: f32) -> Layer {
    window_at(WINDOW, effects, tint, opacity)
}

/// The window layer over `dst`, with `effects`, `tint` and group `opacity`.
fn window_at(dst: Rect, effects: Effects, tint: Color, opacity: f32) -> Layer {
    Layer::Surface(Surface {
        source: SurfaceSource::Snapshot(window_picture()),
        src: RectF {
            x: 0.0,
            y: 0.0,
            width: 16.0,
            height: 9.0,
        },
        dst,
        transform: smithay::utils::Transform::Normal,
        opacity,
        tint,
        corner_radius: 0.0,
        silhouette: None,
        effects,
        model: None,
        secure: false,
        content: None,
    })
}

fn one(pass: Pass) -> Effects {
    let mut effects = Effects::new();
    effects.push(pass).expect("a pass in range");
    effects
}

fn shadow() -> Pass {
    Pass::Shadow(Shadow {
        offset: Vec3::new(0.0, 3.0, 0.0),
        blur: 6.0,
        spread: 1.0,
        opacity: 1.0,
        color: Color::from_rgba8(0, 0, 0, 160),
        frame: false,
        inset: false,
    })
}

fn blur() -> Pass {
    Pass::Blur(BlurParams {
        radius: 4.0,
        passes: 2,
        tint: Color::from_rgba8(255, 255, 255, 40),
        ..BlurParams::default()
    })
}

/// A glass layer: no colour of its own, so what it shows is the blur of what is behind it.
fn glass() -> Layer {
    let mut glass = Solid::new(Rect::new(6, 5, 20, 13), Color::TRANSPARENT);
    glass.effects = one(blur());
    Layer::Solid(glass)
}

/// The outside border of the border and filter cases: opaque green.
fn green() -> Color {
    Color::from_rgba8(0, 200, 0, 255)
}

/// A border: a ring of `width` along the layer's edge, `offset` from it, outside or (`inset`) inside.
fn border(width: f32, offset: f32, inset: bool, color: Color) -> Pass {
    Pass::Border(Border {
        width,
        offset,
        inset,
        color,
    })
}

/// A solid layer with no colour of its own, so what it shows is what its effects draw over the backdrop.
fn clear(dst: Rect, radius: f32, effects: Effects) -> Layer {
    let mut layer = Solid::new(dst, Color::TRANSPARENT);
    layer.corner_radius = radius;
    layer.effects = effects;
    Layer::Solid(layer)
}

/// A glass layer over `dst` that blurs with `params` and draws nothing of its own.
fn glass_of(dst: Rect, params: BlurParams) -> Layer {
    clear(dst, 0.0, one(Pass::Blur(params)))
}

/// An inset shadow: the colour falls from the hole's edge inwards over `blur`.
fn inset_shadow() -> Pass {
    Pass::Shadow(Shadow {
        offset: Vec3::new(0.0, 2.0, 0.0),
        blur: 4.0,
        spread: 0.0,
        opacity: 1.0,
        color: Color::from_rgba8(0, 0, 0, 200),
        frame: false,
        inset: true,
    })
}

/// The grade of the filter case.
const FILTER: Grade = Grade {
    saturate: 0.5,
    brightness: 1.1,
    contrast: 1.2,
    noise: 0.0,
};

/// A colour as the picture holds it: straight, eight bits a channel.
fn bytes(colour: Color) -> [u8; 3] {
    [colour.r, colour.g, colour.b].map(|channel| (channel * 255.0).round() as u8)
}

/// The window's `[r, g, b]` over `backdrop` at `opacity`, as the source-over blend gives it.
fn over(top: [f32; 3], opacity: f32, under: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| top[i] * opacity + under[i] * (1.0 - opacity))
}

fn floats(colour: [u8; 3]) -> [f32; 3] {
    colour.map(f32::from)
}

fn rounded(colour: [f32; 3]) -> [u8; 3] {
    colour.map(|channel| channel.round() as u8)
}

const TINT: Color = Color::new(0.5, 0.8, 1.0, 1.0);

/// The backdrop's two colours and the window's, as the probes read them.
const BLUE: [u8; 3] = [30, 60, 160];
const PALE: [u8; 3] = [240, 230, 210];
const ORANGE: [u8; 3] = [230, 120, 30];

/// One named scene.
pub struct Case {
    /// The case's name; its golden is `tests/golden/effects_<name>.txt`.
    pub name: &'static str,
    /// The layers that go over the backdrop.
    pub layers: fn() -> Vec<Layer>,
    /// Whether the software renderer draws this scene as well, and so is checked against the same picture.
    pub software: bool,
    /// The most a channel of a pixel may differ from the golden.
    pub tolerance: u8,
    /// Statements about the picture that hold whatever the golden says. They panic when one does not.
    pub probes: fn(&Image),
}

/// The scenes every renderer is held to.
pub const CASES: [Case; 15] = [
    Case {
        name: "shadow",
        layers: || vec![window(one(shadow()), Color::WHITE, 1.0)],
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            assert_eq!(rgb(image, 12, 10), ORANGE, "the window is over its shadow");
            // Below the window, on the pale half: the shadow darkens it and the backdrop far away is untouched.
            let under = rgb(image, 20, 17);
            assert!(
                under.iter().zip(PALE).all(|(got, plain)| *got < plain),
                "a shadow darkens the backdrop under the window: {under:?}"
            );
            assert_eq!(rgb(image, 30, 1), PALE, "and leaves the corner alone");
        },
    },
    Case {
        name: "blur",
        layers: || vec![glass(), window(Effects::new(), Color::WHITE, 1.0)],
        software: true,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            assert_eq!(rgb(image, 12, 10), ORANGE, "the window is over its glass");
            // Below the window, across the blue/pale edge: the blur softens it.
            let blue_side = rgb(image, 15, 17);
            let pale_side = rgb(image, 16, 17);
            assert!(
                blue_side[0] > BLUE[0] + 20,
                "blue is blurred towards pale: {blue_side:?}"
            );
            assert!(
                pale_side[0] < PALE[0] - 20,
                "pale is blurred towards blue: {pale_side:?}"
            );
        },
    },
    Case {
        name: "tint",
        layers: || vec![window(Effects::new(), TINT, 1.0)],
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            let want = [(230.0_f32 * 0.5), (120.0 * 0.8), 30.0].map(|channel| channel.round() as u8);
            assert_close(
                rgb(image, 12, 10),
                want,
                SHAPE_TOLERANCE,
                "the window's colour times the tint",
            );
        },
    },
    Case {
        name: "opacity",
        layers: || vec![window(Effects::new(), Color::WHITE, 0.5)],
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            // Over the pale half: half the window and half the backdrop.
            let want = [0, 1, 2].map(|i| ((ORANGE[i] as f32 + PALE[i] as f32) / 2.0).round() as u8);
            assert_close(
                rgb(image, 20, 10),
                want,
                SHAPE_TOLERANCE,
                "half the window over the backdrop",
            );
        },
    },
    Case {
        name: "stack",
        layers: || {
            let mut chain = Effects::new();
            chain.push(shadow()).expect("a shadow");
            chain.push(blur()).expect("a blur");
            vec![window(chain, TINT, 0.6)]
        },
        software: true,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            let window_pixel = rgb(image, 12, 10);
            assert_ne!(
                window_pixel, ORANGE,
                "a tinted translucent window is not its own colour"
            );
            assert_ne!(window_pixel, BLUE, "and the backdrop does not show through whole");
        },
    },
    Case {
        name: "border",
        layers: || {
            let mut chain = Effects::new();
            // A ring outside the window with a one pixel gap, and a white one on its inside edge.
            chain.push(border(2.0, 1.0, false, green())).expect("a border");
            chain
                .push(border(1.0, 0.0, true, Color::from_rgba8(255, 255, 255, 255)))
                .expect("a border");
            vec![window(chain, Color::WHITE, 1.0)]
        },
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            assert_eq!(
                rgb(image, 12, 10),
                ORANGE,
                "the window's own pixels are inside the rings"
            );
            assert_eq!(
                rgb(image, 8, 10),
                [255, 255, 255],
                "the inside ring is the window's edge column"
            );
            assert_eq!(rgb(image, 23, 10), [255, 255, 255], "and its far edge column");
            assert_eq!(rgb(image, 7, 10), BLUE, "the offset leaves a gap outside the window");
            assert_eq!(
                rgb(image, 6, 10),
                bytes(green()),
                "the outside ring starts after the gap"
            );
            assert_eq!(rgb(image, 5, 10), bytes(green()), "and is two pixels wide");
            assert_eq!(rgb(image, 4, 10), BLUE, "and ends there");
        },
    },
    Case {
        name: "corners",
        layers: || {
            // Shadow, glass, a half-opaque background and a border on one layer with a radius of 4. The glass is a flat white
            // (a blur tinted all the way), so the corner it must not reach is plain to see.
            let mut chain = Effects::new();
            chain.push(shadow()).expect("a shadow");
            chain
                .push(Pass::Blur(BlurParams {
                    radius: 4.0,
                    passes: 2,
                    tint: Color::WHITE,
                    ..BlurParams::default()
                }))
                .expect("a blur");
            chain
                .push(Pass::Background {
                    color: Color::from_rgba8(200, 40, 40, 128),
                })
                .expect("a background");
            chain.push(border(1.0, 0.0, false, green())).expect("a border");
            vec![clear(WINDOW, 4.0, chain)]
        },
        // The software renderer draws this blur too, but not these pixels: it composes the layer's passes as one group and cuts
        // the group by the rounded edge once, where the GPU renderers blend each pass with the edge's coverage. The eight
        // anti-aliased pixels of the four arcs differ by up to 14 levels (tolerance 4); every other pixel is within 3.
        software: false,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            // The background at 128 of 255 over the white glass.
            let share = 128.0 / 255.0;
            let fill = [200.0, 40.0, 40.0].map(|channel| 255.0 * (1.0 - share) + channel * share);
            let fill = rounded(fill);
            assert_close(
                rgb(image, 16, 10),
                fill,
                BLUR_TOLERANCE,
                "the background is over the glass",
            );
            assert_close(
                rgb(image, 12, 7),
                fill,
                BLUR_TOLERANCE,
                "up to the straight part of its edge",
            );
            for (x, y) in [(8, 7), (23, 15)] {
                let corner = rgb(image, x, y);
                assert_ne!(
                    corner,
                    [255, 255, 255],
                    "the glass does not reach the corner ({x}, {y}) the radius cut away"
                );
                assert!(
                    corner
                        .iter()
                        .zip(fill)
                        .any(|(got, plain)| got.abs_diff(plain) > BLUR_TOLERANCE),
                    "nor does the background: {corner:?}"
                );
            }
            assert_eq!(
                rgb(image, 7, 11),
                bytes(green()),
                "the border runs along the straight edge"
            );
            assert_ne!(
                rgb(image, 7, 7),
                bytes(green()),
                "and does not reach the square corner the radius cut away"
            );
        },
    },
    Case {
        name: "inset_shadow",
        layers: || vec![clear(Rect::new(6, 5, 20, 13), 4.0, one(inset_shadow()))],
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            assert_close(
                rgb(image, 16, 11),
                PALE,
                SHAPE_TOLERANCE,
                "the middle of the layer is untouched",
            );
            assert_eq!(rgb(image, 6, 5), BLUE, "the corner the radius cut away is untouched");
            // The hole is moved down by the offset, so the top edge is under the full shadow and the bottom edge
            // only under the start of the falloff.
            let top = rgb(image, 16, 5);
            let bottom = rgb(image, 16, 17);
            assert!(
                top.iter().zip(PALE).all(|(got, plain)| *got < plain / 2),
                "the top edge is dark: {top:?}"
            );
            assert!(
                bottom.iter().zip(top).all(|(got, dark)| *got > dark),
                "the bottom edge is lighter than the top: {bottom:?}, {top:?}"
            );
            assert!(
                bottom.iter().zip(PALE).all(|(got, plain)| *got < plain),
                "but darker than the backdrop: {bottom:?}"
            );
        },
    },
    Case {
        name: "background",
        layers: || {
            let fill = Color::from_rgba8(200, 40, 40, 255);
            vec![window(one(Pass::Background { color: fill }), Color::WHITE, 0.5)]
        },
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            // Half the fill over the backdrop, then half the window over that: the fill is under the content.
            let fill = floats([200, 40, 40]);
            for (x, backdrop) in [(12, BLUE), (20, PALE)] {
                let under = over(fill, 0.5, floats(backdrop));
                let want = rounded(over(floats(ORANGE), 0.5, under));
                assert_close(
                    rgb(image, x, 10),
                    want,
                    SHAPE_TOLERANCE,
                    "the window over its background",
                );
            }
            assert_eq!(rgb(image, 7, 10), BLUE, "the fill stops at the window's edge");
            assert_eq!(rgb(image, 24, 10), PALE, "on every side");
        },
    },
    Case {
        name: "filter_grade",
        layers: || {
            let mut chain = Effects::new();
            chain.push(border(1.0, 0.0, false, green())).expect("a border");
            chain
                .push(Pass::Filter(FilterParams {
                    blur: 0.0,
                    saturate: FILTER.saturate,
                    brightness: FILTER.brightness,
                    contrast: FILTER.contrast,
                }))
                .expect("a filter");
            vec![window(chain, Color::WHITE, 1.0)]
        },
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            let graded = |colour: Color| bytes(grade::apply(FILTER, colour));
            assert_close(
                rgb(image, 12, 10),
                graded(Color::from_rgba8(ORANGE[0], ORANGE[1], ORANGE[2], 255)),
                SHAPE_TOLERANCE,
                "the window's pixels are graded",
            );
            assert_close(
                rgb(image, 12, 7),
                graded(Color::from_rgba8(250, 190, 90, 255)),
                SHAPE_TOLERANCE,
                "its lighter row too",
            );
            assert_close(rgb(image, 7, 10), graded(green()), SHAPE_TOLERANCE, "so is its border");
            assert_eq!(rgb(image, 30, 1), PALE, "what is behind the window is not");
            assert_eq!(rgb(image, 3, 3), BLUE, "on either side");
        },
    },
    Case {
        name: "blur_downscale",
        layers: || {
            // Two glasses across the backdrop's edge, one blurring at half the resolution and one at a quarter.
            let blur = |downscale: f32| BlurParams {
                radius: 4.0,
                passes: 2,
                downscale,
                ..BlurParams::default()
            };
            vec![
                glass_of(Rect::new(8, 1, 16, 10), blur(0.5)),
                glass_of(Rect::new(8, 13, 16, 10), blur(0.25)),
            ]
        },
        software: true,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            for y in [5, 17] {
                let blue_side = rgb(image, 15, y);
                let pale_side = rgb(image, 16, y);
                assert!(
                    blue_side[0] > BLUE[0] + 20,
                    "row {y}: blue is blurred towards pale: {blue_side:?}"
                );
                assert!(
                    pale_side[0] < PALE[0] - 20,
                    "row {y}: pale is blurred towards blue: {pale_side:?}"
                );
                assert_close(rgb(image, 8, y), BLUE, 12, "the glass's far edge keeps its backdrop");
                assert_close(rgb(image, 23, y), PALE, 12, "and so does its other side");
            }
            assert_eq!(rgb(image, 15, 11), BLUE, "the gap between the glasses is not blurred");
            assert_eq!(rgb(image, 16, 12), PALE, "on either side of the edge");
        },
    },
    Case {
        name: "backdrop_grade",
        layers: || {
            let grade = BlurParams {
                radius: 4.0,
                passes: 2,
                saturation: 0.0,
                noise: 0.5,
                ..BlurParams::default()
            };
            vec![glass_of(Rect::new(6, 5, 20, 13), grade)]
        },
        software: true,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            // No saturation takes the backdrop to its luma grey; grain adds the same amount to every channel.
            for x in 20..25 {
                let pixel = rgb(image, x, 10);
                assert!(
                    pixel.iter().all(|channel| channel.abs_diff(pixel[0]) <= 1),
                    "x {x}: the backdrop is grey: {pixel:?}"
                );
            }
            let row: Vec<u8> = (19..26).map(|x| rgb(image, x, 11)[0]).collect();
            assert!(
                row.windows(2).any(|pair| pair[0] != pair[1]),
                "grain makes a flat backdrop uneven: {row:?}"
            );
            assert_eq!(rgb(image, 30, 1), PALE, "outside the glass nothing is graded");
            assert_eq!(rgb(image, 3, 3), BLUE, "on either side");
        },
    },
    Case {
        name: "filter_blur",
        layers: || {
            let filter = Pass::Filter(FilterParams {
                blur: 4.0,
                ..FilterParams::default()
            });
            vec![window(one(filter), Color::WHITE, 1.0)]
        },
        software: true,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            let inside = rgb(image, 16, 11);
            assert_close(inside, ORANGE, 8, "the middle of the window keeps its colour");
            let left = rgb(image, 7, 10);
            let right = rgb(image, 24, 10);
            assert!(
                left[0] > BLUE[0] + 10,
                "the blurred window spills past its left edge: {left:?}"
            );
            assert!(right[1] < PALE[1] - 10, "and past its right edge: {right:?}");
            assert!(
                rgb(image, 8, 10)[0] < ORANGE[0] - 10,
                "its own edge is softened to the backdrop"
            );
            assert_eq!(rgb(image, 30, 1), PALE, "what is far behind the window is not blurred");
            assert_eq!(rgb(image, 3, 3), BLUE, "on either side");
        },
    },
    Case {
        name: "shadow_opacity",
        layers: || {
            // Two half-opaque windows with the same shadow: one over the blue half, one over the pale half and with
            // glass. The layer's opacity fades its shadow too, whether or not the layer is a group.
            let shadow = || {
                Pass::Shadow(Shadow {
                    offset: Vec3::new(0.0, 3.0, 0.0),
                    blur: 4.0,
                    spread: 1.0,
                    opacity: 1.0,
                    color: Color::from_rgba8(0, 0, 0, 160),
                    frame: false,
                    inset: false,
                })
            };
            let mut with_glass = Effects::new();
            with_glass.push(shadow()).expect("a shadow");
            with_glass.push(blur()).expect("a blur");
            vec![
                window_at(Rect::new(3, 5, 10, 8), one(shadow()), Color::WHITE, 0.5),
                window_at(Rect::new(19, 5, 10, 8), with_glass, Color::WHITE, 0.5),
            ]
        },
        software: true,
        tolerance: BLUR_TOLERANCE,
        probes: |image| {
            // Below each window the shadow lies fully over the backdrop, at its alpha (160 of 255) times the opacity.
            let fade = 1.0 - 160.0 / 255.0 * 0.5;
            let under = |backdrop: [u8; 3]| rounded(floats(backdrop).map(|channel| channel * fade));
            assert_close(
                rgb(image, 8, 14),
                under(BLUE),
                SHAPE_TOLERANCE,
                "the shadow of the plain window is half faded",
            );
            assert_close(
                rgb(image, 24, 14),
                under(PALE),
                SHAPE_TOLERANCE,
                "and so is the shadow of the glass one",
            );
            let window_pixel = rgb(image, 8, 9);
            let want = rounded(over(floats(ORANGE), 0.5, floats(under(BLUE))));
            assert_close(
                window_pixel,
                want,
                SHAPE_TOLERANCE,
                "the window is half over its own faded shadow",
            );
            assert_eq!(rgb(image, 30, 1), PALE, "far from both nothing changes");
        },
    },
    Case {
        // A buffer of six colours under each of the eight `wl_surface.set_buffer_transform` values, drawn at 1:1 so every
        // pixel is one texel: a renderer that ignores the transform, or turns the wrong way, shows the colours in the
        // wrong places.
        name: "transform",
        layers: || TRANSFORMS.iter().map(|&transform| turned(transform)).collect(),
        software: true,
        tolerance: SHAPE_TOLERANCE,
        probes: |image| {
            for transform in TRANSFORMS {
                let dst = turned_dst(transform);
                let map = TextureMap::oriented([0.0, 0.0, 1.0, 1.0], transform);
                for y in 0..dst.height {
                    for x in 0..dst.width {
                        let local = [
                            (x as f32 + 0.5) / dst.width as f32,
                            (y as f32 + 0.5) / dst.height as f32,
                        ];
                        let [u, v] = map.sample(local);
                        let texel = ((v * 2.0) as usize) * 3 + (u * 3.0) as usize;
                        assert_eq!(
                            rgb(image, dst.x + x as i32, dst.y + y as i32),
                            SIX[texel],
                            "{transform:?}: the pixel ({x}, {y}) of the turned buffer shows its texel {texel}"
                        );
                    }
                }
            }
        },
    },
];

/// The scenes of colour management: client buffers that describe their colours (`wp_color_management_v1`) on an SDR
/// output. A renderer is held to them once it converts a described surface; they are kept apart from [`CASES`] so a
/// renderer that does not yet is not (`check_cases`).
pub const COLOUR_CASES: [Case; 1] = [Case {
    name: "colour",
    layers: colour_layers,
    software: true,
    tolerance: SHAPE_TOLERANCE,
    probes: |image| {
        for (index, description) in DESCRIBED.iter().enumerate() {
            let dst = described_dst(index);
            let transform =
                description.and_then(|description| ColourTransform::between(&description, &ImageDescription::SRGB));
            for (block, codes) in COLOUR_BLOCKS[index].iter().enumerate() {
                let want = match transform {
                    Some(transform) => transform
                        .apply(codes.map(|code| f32::from(code) / 255.0))
                        .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8),
                    None => *codes,
                };
                let (column, row) = (block as i32 % 4, block as i32 / 4);
                assert_close(
                    rgb(image, dst.x + 2 * column, dst.y + 3 * row + 1),
                    want,
                    2,
                    &format!("described surface {index}, block {block} ({description:?})"),
                );
            }
        }
    },
}];

/// HDR10 content mastered to 1000 cd/m².
const PQ_BT2020: ImageDescription = ImageDescription {
    transfer: TransferFunction::St2084Pq,
    primaries: Primaries::BT2020,
    luminances: crate::colour::Luminances {
        min: 0.005,
        max: crate::colour::PQ_PEAK,
        reference: crate::colour::HDR_REFERENCE_WHITE,
    },
    max_content: Some(1000.0),
};

/// Display P3: the sRGB curve on wider primaries.
const DISPLAY_P3: ImageDescription = ImageDescription {
    primaries: Primaries::DISPLAY_P3,
    ..ImageDescription::SRGB
};

/// Linear light on the sRGB primaries, 1.0 at reference white (scRGB-like).
const LINEAR: ImageDescription = ImageDescription {
    transfer: TransferFunction::ExtLinear,
    ..ImageDescription::SRGB
};

/// What each buffer of the `colour` scene says its pixels mean: PQ BT.2020, Display P3, linear, nothing, and sRGB
/// named (the last two are the output's own space, so they are drawn as they are).
const DESCRIBED: [Option<ImageDescription>; 5] = [
    Some(PQ_BT2020),
    Some(DISPLAY_P3),
    Some(LINEAR),
    None,
    Some(ImageDescription::SRGB),
];

/// The codes of each buffer: four columns of two pixels by two rows of three. PQ: black, 100, 203 (reference white) and
/// 1000 cd/m² grey, then BT.2020 red, green and blue at 203 cd/m² and a 4000 cd/m² white beyond the content's peak. P3:
/// its primaries and white, two saturated colours, a grey and black. Linear: black, 0.05, 0.18, 0.5, white, red, a dark
/// green and a blue. The last two buffers repeat the P3 codes.
const COLOUR_BLOCKS: [[[u8; 3]; 8]; 5] = [
    [
        [0, 0, 0],
        [130, 130, 130],
        [149, 149, 149],
        [192, 192, 192],
        [149, 0, 0],
        [0, 149, 0],
        [0, 0, 149],
        [230, 230, 230],
    ],
    P3_BLOCKS,
    [
        [0, 0, 0],
        [13, 13, 13],
        [46, 46, 46],
        [128, 128, 128],
        [255, 255, 255],
        [255, 0, 0],
        [0, 64, 0],
        [20, 40, 200],
    ],
    P3_BLOCKS,
    P3_BLOCKS,
];

const P3_BLOCKS: [[u8; 3]; 8] = [
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 255, 255],
    [200, 60, 40],
    [60, 200, 90],
    [128, 128, 128],
    [0, 0, 0],
];

/// Where buffer `index` of the `colour` scene is shown, eight by six pixels at one to one: three across the top, two
/// below.
fn described_dst(index: usize) -> Rect {
    let index = index as i32;
    Rect::new(2 + 10 * (index % 3), 2 + 11 * (index / 3), 8, 6)
}

/// The `colour` scene's buffers, made once by a client that lives as long as the process: a layer holds a `wl_buffer`,
/// which is only alive while its server and client are, and a case's layers are made by a plain function.
static COLOUR_BUFFERS: LazyLock<Vec<WlBuffer>> = LazyLock::new(|| {
    let specs = COLOUR_BLOCKS
        .iter()
        .map(|blocks| {
            BufferSpec::xrgb(8, 6, |x, y| {
                let [r, g, b] = blocks[(y / 3 * 4 + x / 2) as usize];
                [r, g, b, 255]
            })
        })
        .collect();
    let client = ShmClient::new(specs);
    let buffers = (0..COLOUR_BLOCKS.len()).map(|index| client.buffer(index)).collect();
    // Kept for the rest of the process: its buffers are drawn by every renderer's tests in it.
    std::mem::forget(client);
    buffers
});

fn colour_layers() -> Vec<Layer> {
    COLOUR_BUFFERS
        .iter()
        .zip(DESCRIBED)
        .enumerate()
        .map(|(index, (buffer, description))| {
            Layer::Surface(Surface {
                source: SurfaceSource::Buffer(ClientBuffer::new(buffer.clone()).with_colour(description)),
                src: RectF {
                    x: 0.0,
                    y: 0.0,
                    width: 8.0,
                    height: 6.0,
                },
                dst: described_dst(index),
                transform: Transform::Normal,
                opacity: 1.0,
                tint: Color::WHITE,
                corner_radius: 0.0,
                silhouette: None,
                effects: Effects::new(),
                model: None,
                secure: false,
                content: None,
            })
        })
        .collect()
}

/// The eight buffer transforms, in the order the `transform` case lays them out: the turns on the top row, the flipped
/// ones below.
const TRANSFORMS: [Transform; 8] = [
    Transform::Normal,
    Transform::_90,
    Transform::_180,
    Transform::_270,
    Transform::Flipped,
    Transform::Flipped90,
    Transform::Flipped180,
    Transform::Flipped270,
];

/// The pixels of the turned buffer, three across and two down, as it is stored.
const SIX: [[u8; 3]; 6] = [
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 255, 0],
    [0, 255, 255],
    [255, 0, 255],
];

/// Where the buffer under `transform` is shown: its own cell, three pixels by two, or two by three after a quarter turn.
fn turned_dst(transform: Transform) -> Rect {
    let index = TRANSFORMS
        .iter()
        .position(|&each| each == transform)
        .expect("one of the eight") as i32;
    let (width, height) = if TextureMap::oriented([0.0, 0.0, 1.0, 1.0], transform).swap {
        (2, 3)
    } else {
        (3, 2)
    };
    Rect::new(3 + 7 * (index % 4), 4 + 10 * (index / 4), width, height)
}

/// The six-colour buffer shown under `transform`.
fn turned(transform: Transform) -> Layer {
    let data = SIX.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
    let picture = Image::new(Size::new(3, 2), 12, data).expect("an image that holds its rows");
    Layer::Surface(Surface {
        source: SurfaceSource::Snapshot(Arc::new(picture)),
        src: RectF {
            x: 0.0,
            y: 0.0,
            width: 3.0,
            height: 2.0,
        },
        dst: turned_dst(transform),
        transform,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::new(),
        model: None,
        secure: false,
        content: None,
    })
}

fn rgb(image: &Image, x: i32, y: i32) -> [u8; 3] {
    let [r, g, b, _] = image.colour_at(x, y).expect("a pixel of the picture");
    [r, g, b]
}

fn assert_close(got: [u8; 3], want: [u8; 3], tolerance: u8, what: &str) {
    assert!(
        got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= tolerance),
        "{what}: drew {got:?}, expected {want:?}"
    );
}

/// The frame of a case: the backdrop with the case's layers over it.
#[must_use]
pub fn frame_of(case: &Case) -> OutputFrame {
    let mut frame = backdrop();
    for layer in (case.layers)() {
        frame.push_layer(layer);
    }
    frame
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("effects_{name}.txt"))
}

/// The picture as text: a line a row, a word of `rrggbbaa` a pixel.
#[must_use]
pub fn render_text(image: &Image) -> String {
    let mut text = String::new();
    for y in 0..SIZE.height as i32 {
        let row: Vec<String> = (0..SIZE.width as i32)
            .map(|x| {
                let [r, g, b, a] = image.colour_at(x, y).expect("a pixel of the picture");
                format!("{r:02x}{g:02x}{b:02x}{a:02x}")
            })
            .collect();
        text.push_str(&row.join(" "));
        text.push('\n');
    }
    text
}

/// The pixels of a golden's text.
#[must_use]
pub fn parse(text: &str) -> Vec<[u8; 4]> {
    text.split_whitespace()
        .map(|word| {
            let channel = |at: usize| u8::from_str_radix(&word[at..at + 2], 16).expect("two hex digits");
            [channel(0), channel(2), channel(4), channel(6)]
        })
        .collect()
}

/// The pixels of the golden of `case`.
///
/// # Panics
///
/// When the file is missing or is not a whole picture.
#[must_use]
pub fn golden(case: &Case) -> Vec<[u8; 4]> {
    let path = golden_path(case.name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "{} is missing; run with GNOBLIN_UPDATE_GOLDEN=<renderer>",
            path.display()
        )
    });
    let golden = parse(&text);
    assert_eq!(
        golden.len(),
        (SIZE.width * SIZE.height) as usize,
        "{}: the golden is a whole picture",
        case.name
    );
    golden
}

/// Whether `GNOBLIN_UPDATE_GOLDEN` names `who`.
fn updating(who: &str) -> bool {
    std::env::var("GNOBLIN_UPDATE_GOLDEN").is_ok_and(|named| named.eq_ignore_ascii_case(who))
}

/// Panics when `image`, drawn by `who`, is not the golden of `case` within its tolerance, naming the first pixel that is
/// not, or when a probe of the case does not hold. With `GNOBLIN_UPDATE_GOLDEN` naming `who`, the probes are checked and
/// the file is written instead of compared.
pub fn check(case: &Case, who: &str, image: &Image) {
    assert_eq!(image.size(), SIZE, "{who}: the picture has the scene's size");
    (case.probes)(image);
    if updating(who) {
        let path = golden_path(case.name);
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("the golden directory");
        std::fs::write(&path, render_text(image)).expect("the golden file");
        return;
    }
    for (index, want) in golden(case).iter().enumerate() {
        let (x, y) = (index as u32 % SIZE.width, index as u32 / SIZE.width);
        let got = image.colour_at(x as i32, y as i32).expect("a pixel of the picture");
        assert!(
            got.iter()
                .zip(want)
                .all(|(got, want)| got.abs_diff(*want) <= case.tolerance),
            "{who} differs from effects_{}.txt at ({x}, {y}): drew {got:?}, golden {want:?}",
            case.name
        );
    }
}

/// Draws every case of [`CASES`] with `draw` and checks each picture. `draw` returns `None` when this machine cannot
/// draw (no device); the cases are then skipped, loudly, which is the only case a skip is allowed.
pub fn check_all(who: &str, draw: impl FnMut(&OutputFrame) -> Option<Image>) {
    check_cases(who, &CASES, draw);
}

/// [`check_all`] for `cases` ([`COLOUR_CASES`], for one).
pub fn check_cases(who: &str, cases: &[Case], mut draw: impl FnMut(&OutputFrame) -> Option<Image>) {
    for case in cases {
        let Some(image) = draw(&frame_of(case)) else {
            println!("skipping the {who} goldens: this machine has no device for it");
            return;
        };
        check(case, who, &image);
    }
}

/// The blur of `backdrop` at `x` as `blur.wgsl` computes it: nine taps `step` pixels apart with a Gaussian of sigma 1.5
/// taps, normalised. It is the model a renderer's backdrop blur is checked against; the backdrop is constant down a
/// column, so the vertical sweep leaves it as it is.
#[must_use]
pub fn reference_blur(backdrop: fn(i32) -> f32, x: i32, step: i32) -> f32 {
    let mut total = 0.0;
    let mut weights = 0.0;
    for index in -4..=4 {
        let weight = (-0.5 * (index * index) as f32 / 2.25).exp();
        total += weight * backdrop(x + index * step);
        weights += weight;
    }
    total / weights
}

/// The blur tests' backdrop, one channel in 0..1: black left of x = 32, white from there on.
#[must_use]
pub fn edge_backdrop(x: i32) -> f32 {
    if x >= 32 { 1.0 } else { 0.0 }
}

/// 256 straight colours, one pixel each on a 16 by 16 grid, that a renderer's colour grade is checked on.
#[must_use]
pub fn grade_palette() -> Vec<[u8; 3]> {
    (0..=255u32)
        .map(|i| [i as u8, (i * 7 % 256) as u8, (i * 13 % 256 + 40) as u8])
        .collect()
}

/// The grades a renderer's shader grade is checked against the CPU grade with: a vivid one, a dull one, one with only a
/// contrast, one that greys and brightens, and the identity.
pub const PARITY_GRADES: [Grade; 5] = [
    Grade {
        saturate: 1.7,
        brightness: 1.2,
        contrast: 1.4,
        noise: 0.0,
    },
    Grade {
        saturate: 0.3,
        brightness: 0.8,
        contrast: 0.6,
        noise: 0.0,
    },
    Grade {
        contrast: 2.0,
        ..Grade::IDENTITY
    },
    Grade {
        saturate: 0.0,
        brightness: 2.0,
        contrast: 1.5,
        noise: 0.0,
    },
    Grade::IDENTITY,
];

/// The 8-bit levels the CPU grade gives an opaque straight colour: what a renderer's graded pixel must match within one
/// level.
#[must_use]
pub fn graded_levels(grade: Grade, [r, g, b]: [u8; 3]) -> [u8; 3] {
    let want = grade::apply(grade, Color::from_rgba8(r, g, b, 255));
    [want.r, want.g, want.b].map(|channel| (channel * 255.0).round() as u8)
}

/// The output the stretched-picture scenes are drawn on.
pub const STRETCH_SIZE: Size = Size::new(800, 600);
/// The colour of the one-pixel picture, and of the one-pixel client buffer, stretched over the whole output.
pub const STRETCH_COLOUR: [u8; 4] = [40, 160, 220, 255];
/// What the stretched-picture scenes are drawn over: grey, so a transparent pixel shows as the background.
pub const STRETCH_BACKGROUND: [u8; 4] = [60, 60, 60, 255];
/// Where the one-pixel-wide bar is stretched: 600 pixels across, one row of the output a row of the picture.
const BAR: Rect = Rect::new(100, 100, 600, 4);
/// The rows of the bar's picture, top first.
const BAR_ROWS: [[u8; 4]; 4] = [
    [200, 50, 50, 255],
    [50, 200, 50, 255],
    [50, 50, 200, 255],
    [220, 220, 220, 255],
];
/// Where the three-by-three picture with a transparent ring is stretched.
const RING: Rect = Rect::new(100, 100, 300, 300);

/// A layer drawing all of `source`, `size` pixels, over `dst`, with no tint, opacity or transform.
#[must_use]
pub fn stretched_layer(source: SurfaceSource, size: Size, dst: Rect) -> Layer {
    Layer::Surface(Surface {
        source,
        src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
        dst,
        transform: Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::new(),
        model: None,
        secure: false,
        content: None,
    })
}

/// A frame of [`STRETCH_SIZE`] over [`STRETCH_BACKGROUND`] with `layer` on it.
#[must_use]
pub fn stretch_frame(layer: Layer) -> OutputFrame {
    let [r, g, b, a] = STRETCH_BACKGROUND;
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(r, g, b, a));
    frame.push_damage(Rect::new(0, 0, STRETCH_SIZE.width, STRETCH_SIZE.height));
    frame.push_layer(layer);
    frame
}

/// A `buffer` node's picture of `width` by `height` premultiplied pixels, `pixel` giving each.
fn picture(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Arc<Image> {
    let data = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| pixel(x, y))
        .collect();
    Arc::new(Image::new(Size::new(width, height), width as usize * 4, data).expect("a packed picture"))
}

/// The one-pixel picture of [`STRETCH_COLOUR`] as `source` makes it a layer, stretched over the whole output: the
/// visual bell's flash. Also the frame a renderer's own test draws a client buffer or a snapshot with.
#[must_use]
pub fn one_pixel_frame(source: impl FnOnce(Arc<Image>) -> SurfaceSource) -> OutputFrame {
    let layer = stretched_layer(
        source(picture(1, 1, |_, _| STRETCH_COLOUR)),
        Size::new(1, 1),
        Rect::new(0, 0, STRETCH_SIZE.width, STRETCH_SIZE.height),
    );
    stretch_frame(layer)
}

/// The frame of a one-pixel client buffer of [`STRETCH_COLOUR`] stretched over the whole output, and the client that
/// holds the buffer, which must outlive the draw.
#[must_use]
pub fn one_pixel_client_frame() -> (ShmClient, OutputFrame) {
    let client = ShmClient::new(vec![BufferSpec::argb(1, 1, |_, _| STRETCH_COLOUR)]);
    let layer = stretched_layer(
        SurfaceSource::Buffer(ClientBuffer::new(client.buffer(0))),
        Size::new(1, 1),
        Rect::new(0, 0, STRETCH_SIZE.width, STRETCH_SIZE.height),
    );
    (client, stretch_frame(layer))
}

/// The pixels on the edges and corners of the output a whole-output stretch is probed at, with the centre.
#[must_use]
pub fn stretch_edge_probes() -> Vec<(i32, i32)> {
    let (right, bottom) = (STRETCH_SIZE.width as i32 - 1, STRETCH_SIZE.height as i32 - 1);
    let mut probes = vec![(right / 2, bottom / 2)];
    for at in [0, 1, right / 3, right / 2, right - 1, right] {
        probes.extend([(at, 0), (at, bottom)]);
    }
    for at in [1, bottom / 3, bottom / 2, bottom - 1] {
        probes.extend([(0, at), (right, at)]);
    }
    probes
}

fn assert_pixel(image: &Image, (x, y): (i32, i32), want: [u8; 4], what: &str) {
    let got = image.colour_at(x, y).expect("a pixel of the picture");
    assert!(
        got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= 1),
        "{what} at ({x}, {y}): drew {got:?}, expected {want:?}"
    );
}

/// Draws the stretched-picture scenes with `draw` and checks each: a `buffer` node's picture
/// ([`SurfaceSource::Picture`]) smaller than its node covers the node at full strength up to sharp edges, with its edge
/// pixels repeated beyond its edges and nothing faded to transparent.
///
/// - An opaque one-pixel picture stretched over the 800 by 600 output is its colour on every pixel, edges and corners
///   included.
/// - A one-pixel-wide picture four rows tall stretched 600 pixels across is each row's colour from its first column to
///   its last, and the background one pixel beyond either end: no faded ends.
/// - A three-by-three picture whose ring of edge pixels is transparent, stretched over 300 by 300, shows the background
///   along its edges and its opaque centre in the middle: an edge that is transparent stays transparent.
///
/// `draw` returns `None` when this machine cannot draw; the scenes are then skipped, loudly.
pub fn check_stretched_pictures(who: &str, mut draw: impl FnMut(&OutputFrame) -> Option<Image>) {
    let Some(flash) = draw(&one_pixel_frame(SurfaceSource::Picture)) else {
        println!("skipping the {who} stretched pictures: this machine has no device for it");
        return;
    };
    assert_eq!(flash.size(), STRETCH_SIZE, "{who}: the picture has the output's size");
    for y in 0..STRETCH_SIZE.height as i32 {
        for x in 0..STRETCH_SIZE.width as i32 {
            assert_pixel(
                &flash,
                (x, y),
                STRETCH_COLOUR,
                &format!("{who}: an opaque one-pixel picture over the output"),
            );
        }
    }

    let bar = stretched_layer(
        SurfaceSource::Picture(picture(1, 4, |_, y| BAR_ROWS[y as usize])),
        Size::new(1, 4),
        BAR,
    );
    let Some(drawn) = draw(&stretch_frame(bar)) else { return };
    let (left, right) = (BAR.x, BAR.x + BAR.width as i32 - 1);
    for (row, colour) in BAR_ROWS.iter().enumerate() {
        let y = BAR.y + row as i32;
        for x in [left, left + 1, (left + right) / 2, right - 1, right] {
            assert_pixel(
                &drawn,
                (x, y),
                *colour,
                &format!("{who}: row {row} of a one-pixel-wide bar"),
            );
        }
        for x in [left - 1, right + 1] {
            assert_pixel(
                &drawn,
                (x, y),
                STRETCH_BACKGROUND,
                &format!("{who}: beyond the bar's end"),
            );
        }
    }
    for y in [BAR.y - 1, BAR.y + BAR.height as i32] {
        assert_pixel(
            &drawn,
            ((left + right) / 2, y),
            STRETCH_BACKGROUND,
            &format!("{who}: above and below the bar"),
        );
    }

    let ringed = stretched_layer(
        SurfaceSource::Picture(picture(3, 3, |x, y| {
            if x == 1 && y == 1 {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 0]
            }
        })),
        Size::new(3, 3),
        RING,
    );
    let Some(drawn) = draw(&stretch_frame(ringed)) else {
        return;
    };
    let (near, far, middle) = (RING.x, RING.x + RING.width as i32 - 1, RING.x + RING.width as i32 / 2);
    for at in [
        (near, near),
        (near, middle),
        (middle, near),
        (far, middle),
        (middle, far),
        (far, far),
    ] {
        assert_pixel(
            &drawn,
            at,
            STRETCH_BACKGROUND,
            &format!("{who}: a transparent edge of a picture"),
        );
    }
    // The middle of the centre pixel's texel is still a bilinear blend with its transparent neighbour, by under one
    // percent, which a GPU's sub-texel precision rounds to a step or two.
    let centre = drawn.colour_at(middle, middle).expect("a pixel of the picture");
    assert!(
        centre.iter().all(|channel| *channel >= 252),
        "{who}: the picture's opaque centre at ({middle}, {middle}): drew {centre:?}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The goldens are not blank and not alike: a case that drew nothing, or the same picture as another, is a golden
    /// that pins nothing.
    #[test]
    fn each_golden_differs_from_the_plain_backdrop_and_from_the_others() {
        let plain_pixels: Vec<[u8; 4]> = (0..SIZE.width * SIZE.height)
            .map(|index| {
                if index % SIZE.width < 16 {
                    [30, 60, 160, 255]
                } else {
                    [240, 230, 210, 255]
                }
            })
            .collect();
        let goldens: Vec<(&str, Vec<[u8; 4]>)> = CASES
            .iter()
            .chain(&COLOUR_CASES)
            .map(|case| (case.name, golden(case)))
            .collect();
        for (name, golden) in &goldens {
            assert_ne!(*golden, plain_pixels, "{name} draws something over the backdrop");
            for (other, other_golden) in &goldens {
                assert!(
                    name == other || golden != other_golden,
                    "{name} and {other} are one picture"
                );
            }
        }
    }

    #[test]
    fn every_golden_passes_its_own_probes() {
        for case in CASES.iter().chain(&COLOUR_CASES) {
            let data: Vec<u8> = golden(case).into_iter().flatten().collect();
            let image = Image::new(SIZE, SIZE.width as usize * 4, data).expect("an image of the golden");
            (case.probes)(&image);
        }
    }
}
