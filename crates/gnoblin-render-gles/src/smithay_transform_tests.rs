//! The buffer transform as a Smithay compositor draws it.
//!
//! niri, COSMIC and Anvil show a client's buffer through Smithay's GLES renderer, which reads a buffer under
//! `wl_surface.set_buffer_transform` with its own texture matrix (`build_texture_mat`). Every renderer here maps a layer
//! with `TextureMap::oriented`, a viewport crop is converted with `geometry::surface_rect_in_buffer`, and the nested
//! backend attaches its frame with `geometry::frame_buffer_transform`; all three are `geometry::surface_to_buffer`, the
//! protocol's mapping as Weston and Mutter compute it. These tests draw with Smithay's renderer itself, on the GLES
//! context this crate makes, and compare every pixel with that mapping: a Smithay host shows a client's turned buffer
//! as Gnoblin does, shows a cropped one the same way, and shows a turned nested output as its panel would.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, ImportMem, Offscreen, Renderer, TextureFilter};
use smithay::utils::{Buffer, Physical, Rectangle, Size, Transform};

use gnoblin_render_frame::geometry::{
    TextureMap, frame_buffer_transform, panel_to_frame, surface_rect_in_buffer, surface_to_buffer,
};
use gnoblin_types::Orientation;

/// The buffer's width and height.
const WIDTH: i32 = 3;
const HEIGHT: i32 = 2;

/// A 3x2 buffer of six colours, RGBA, row by row: no two pixels alike, so no turn or flip can pass for another.
const BUFFER: [[u8; 4]; 6] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 0, 255],
    [0, 255, 255, 255],
    [255, 0, 255, 255],
];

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

/// Smithay's renderer on this crate's context, or a printed reason when this machine cannot make one.
fn smithay() -> Option<Host> {
    match crate::egl::context() {
        Ok(mut renderer) => {
            // Every sample below lands on a texel's centre, so nearest and linear filtering agree; nearest keeps a
            // driver's rounding out of it.
            renderer.upscale_filter(TextureFilter::Nearest).expect("a filter");
            renderer.downscale_filter(TextureFilter::Nearest).expect("a filter");
            Some(Host::new(renderer))
        }
        Err(error) => {
            println!("skipping the Smithay renderer test: {error} (no surfaceless EGL context on this machine)");
            None
        }
    }
}

/// The buffer's pixel at a point of the buffer, in buffer pixels.
fn buffer_pixel([x, y]: [f64; 2]) -> [u8; 4] {
    let column = (x.floor() as i32).clamp(0, WIDTH - 1);
    let row = (y.floor() as i32).clamp(0, HEIGHT - 1);
    BUFFER[(row * WIDTH + column) as usize]
}

/// What Smithay's renderer draws when it shows `src` of the buffer (buffer pixels) under `transform` into a target of
/// `size`: the target's rows in the order the read returns them, RGBA.
fn smithay_reads(renderer: &mut GlowRenderer, src: [f64; 4], transform: Transform, size: (i32, i32)) -> Vec<[u8; 4]> {
    let bytes: Vec<u8> = BUFFER.iter().flatten().copied().collect();
    // ABGR8888 is R, G, B, A in memory.
    let texture = renderer
        .import_memory(&bytes, Fourcc::Abgr8888, Size::from((WIDTH, HEIGHT)), false)
        .expect("the buffer is imported");
    let mut target: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, Size::<i32, Buffer>::from(size))
        .expect("a target");
    let mut framebuffer = renderer.bind(&mut target).expect("the target is bound");
    let output = Size::<i32, Physical>::from(size);
    let whole = Rectangle::from_size(output);
    {
        let mut frame = renderer
            .render(&mut framebuffer, output, Transform::Normal)
            .expect("a frame");
        frame.clear(Color32F::TRANSPARENT, &[whole]).expect("a clear");
        frame
            .render_texture_from_to(
                &texture,
                Rectangle::new((src[0], src[1]).into(), (src[2], src[3]).into()),
                whole,
                &[whole],
                &[],
                transform,
                1.0,
            )
            .expect("the buffer is drawn");
        let _ = frame.finish().expect("the frame finishes");
    }
    let mapping = renderer
        .copy_framebuffer(&framebuffer, Rectangle::from_size(Size::from(size)), Fourcc::Abgr8888)
        .expect("the target is read");
    let data = renderer.map_texture(&mapping).expect("the read is mapped");
    data.as_chunks::<4>().0.to_vec()
}

/// Smithay's renderer, and whether its reads of a target it drew into start at the bottom row (GL's origin).
///
/// `Transform::Normal` shows the buffer as it is stored in every implementation, so its draw says the order; a draw that
/// is neither the buffer nor the buffer upside down fails here.
struct Host {
    renderer: GlowRenderer,
    bottom_first: bool,
}

impl Host {
    fn new(mut renderer: GlowRenderer) -> Self {
        let whole = [0.0, 0.0, f64::from(WIDTH), f64::from(HEIGHT)];
        let read = smithay_reads(&mut renderer, whole, Transform::Normal, (WIDTH, HEIGHT));
        let upside_down: Vec<[u8; 4]> = BUFFER
            .as_chunks::<{ WIDTH as usize }>()
            .0
            .iter()
            .rev()
            .flatten()
            .copied()
            .collect();
        let bottom_first = if read == BUFFER {
            false
        } else if read == upside_down {
            true
        } else {
            panic!("Smithay's renderer drew the untransformed buffer as {read:?}");
        };
        Self { renderer, bottom_first }
    }

    /// [`smithay_reads`], top row first.
    fn draws(&mut self, src: [f64; 4], transform: Transform, size: (i32, i32)) -> Vec<[u8; 4]> {
        let read = smithay_reads(&mut self.renderer, src, transform, size);
        if self.bottom_first {
            read.chunks_exact(size.0 as usize).rev().flatten().copied().collect()
        } else {
            read
        }
    }
}

/// The surface's size for the buffer under `transform`.
fn surface_of(transform: Transform) -> (i32, i32) {
    let size = transform.transform_size(Size::<i32, Buffer>::from((WIDTH, HEIGHT)));
    (size.w, size.h)
}

#[test]
fn a_smithay_host_shows_every_turned_buffer_as_the_texture_map_samples_it() {
    let Some(mut host) = smithay() else { return };
    for transform in TRANSFORMS {
        let (width, height) = surface_of(transform);
        let drawn = host.draws(
            [0.0, 0.0, f64::from(WIDTH), f64::from(HEIGHT)],
            transform,
            (width, height),
        );
        let map = TextureMap::oriented([0.0, 0.0, 1.0, 1.0], transform);
        for y in 0..height {
            for x in 0..width {
                let centre = [(f64::from(x) + 0.5), (f64::from(y) + 0.5)];
                let protocol = buffer_pixel(surface_to_buffer(
                    transform,
                    centre,
                    [f64::from(width), f64::from(height)],
                ));
                let [u, v] = map.sample([
                    (centre[0] / f64::from(width)) as f32,
                    (centre[1] / f64::from(height)) as f32,
                ]);
                let sampled = buffer_pixel([f64::from(u) * f64::from(WIDTH), f64::from(v) * f64::from(HEIGHT)]);
                assert_eq!(protocol, sampled, "{transform:?}: the texture map at ({x}, {y})");
                assert_eq!(
                    drawn[(y * width + x) as usize],
                    protocol,
                    "{transform:?}: Smithay's renderer at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn a_smithay_host_crops_a_turned_buffer_where_the_protocol_puts_the_crop() {
    let Some(mut host) = smithay() else { return };
    for transform in TRANSFORMS {
        let (width, height) = surface_of(transform);
        // The surface's left column: a strip of whole pixels that is not centred, so a crop taken from the wrong side
        // of the buffer shows other colours.
        let crop = [0.0, 0.0, 1.0, f64::from(height)];
        let src = surface_rect_in_buffer(transform, crop, [f64::from(width), f64::from(height)]);
        let size = (crop[2] as i32, crop[3] as i32);
        let drawn = host.draws(src, transform, size);
        for y in 0..size.1 {
            for x in 0..size.0 {
                // The crop shows the surface's own pixels at its place.
                let want = buffer_pixel(surface_to_buffer(
                    transform,
                    [crop[0] + f64::from(x) + 0.5, crop[1] + f64::from(y) + 0.5],
                    [f64::from(width), f64::from(height)],
                ));
                assert_eq!(
                    drawn[(y * size.0 + x) as usize],
                    want,
                    "{transform:?}: the crop {crop:?} (buffer {src:?}) at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn a_smithay_host_shows_a_turned_nested_output_as_its_panel_would() {
    // The nested backend attaches the frame it composed upright (here the 3x2 buffer) with
    // `frame_buffer_transform`: the window on the host is the panel, and each of its pixels must show the frame's pixel
    // the panel shows there (`panel_to_frame`, the mapping the DRM scan-out pass and touch input use).
    let Some(mut host) = smithay() else { return };
    for orientation in Orientation::ALL {
        let transform = frame_buffer_transform(orientation);
        let (width, height) = surface_of(transform);
        let drawn = host.draws(
            [0.0, 0.0, f64::from(WIDTH), f64::from(HEIGHT)],
            transform,
            (width, height),
        );
        for y in 0..height {
            for x in 0..width {
                let [fx, fy] = panel_to_frame(
                    orientation,
                    [
                        (f64::from(x) + 0.5) / f64::from(width),
                        (f64::from(y) + 0.5) / f64::from(height),
                    ],
                );
                let want = buffer_pixel([fx * f64::from(WIDTH), fy * f64::from(HEIGHT)]);
                assert_eq!(
                    drawn[(y * width + x) as usize],
                    want,
                    "{orientation}: the panel's ({x}, {y})"
                );
            }
        }
    }
}
