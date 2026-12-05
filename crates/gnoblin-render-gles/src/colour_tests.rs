//! Colour management on GLES (`colour.rs`, failure modes 1 to 4), on any GLES context (llvmpipe on the box).

use gnoblin_render_frame::colour::{
    ColourTransform, HdrLevels, ImageDescription, PQ_PEAK, Primaries, TransferFunction,
};
use gnoblin_render_frame::frame::{ContentKey, OutputFrame};
use gnoblin_types::{Color, Rect, Scale, Size};

use crate::Gles;
use crate::gl::Storage;

/// HDR10 content mastered to 1000 cd/m².
fn hdr10() -> ImageDescription {
    ImageDescription {
        transfer: TransferFunction::St2084Pq,
        primaries: Primaries::BT2020,
        luminances: ImageDescription::default_luminances(TransferFunction::St2084Pq),
        max_content: Some(1000.0),
    }
}

/// A 1000 cd/m² display with SDR white at 203.
const LEVELS: HdrLevels = HdrLevels {
    sdr_white: 203,
    min: 500,
    peak: 1000,
};

fn code(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A renderer, or `None` (and SKIPPED printed) on a machine with no GLES context.
fn renderer() -> Option<Gles> {
    match Gles::new(Size::new(4, 4)) {
        Ok(gles) => Some(gles),
        Err(error) => {
            eprintln!("SKIPPED: no GLES context on this machine: {error}");
            None
        }
    }
}

#[test]
fn the_colour_pass_is_the_cpu_transform() {
    let Some(mut gles) = renderer() else { return };
    let pq = |nits: f64| code(TransferFunction::St2084Pq.encode(nits / PQ_PEAK));
    // Black, a grey below the knee, reference white and a highlight; a saturated BT.2020 green; opaque.
    let codes: [[u8; 3]; 4] = [
        [0, 0, 0],
        [pq(50.0), pq(50.0), pq(50.0)],
        [pq(203.0), pq(203.0), pq(203.0)],
        [pq(0.0), pq(600.0), pq(0.0)],
    ];
    let pixels: Vec<u8> = codes.iter().flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255]).collect();
    let source = gles.device.texture((4, 1), &pixels).expect("a source texture");
    let p3 = ImageDescription {
        primaries: Primaries::DISPLAY_P3,
        ..ImageDescription::SRGB
    };
    for description in [hdr10(), p3] {
        let transform = ColourTransform::between(&description, &ImageDescription::SRGB).expect("a transform");
        let picture = gles
            .convert_colour(source, Size::new(4, 1), &transform, Storage::Rgba8)
            .expect("the picture converted");
        let bytes = gles
            .device
            .read_texture(picture.texture())
            .expect("the picture read back");
        gles.device.release(picture);
        for (index, rgb) in codes.iter().enumerate() {
            let want = transform.apply(rgb.map(|value| f32::from(value) / 255.0));
            let got = &bytes[index * 4..index * 4 + 4];
            for channel in 0..3 {
                assert!(
                    got[channel].abs_diff(code(f64::from(want[channel]))) <= 2,
                    "{description:?} pixel {index}: got {got:?}, the CPU says {want:?}"
                );
            }
            assert_eq!(got[3], 255, "alpha is kept");
        }
    }
}

#[test]
fn an_srgb_surface_is_not_converted() {
    let Some(mut gles) = renderer() else { return };
    let source = gles.device.texture((2, 2), &[200; 16]).expect("a source texture");
    let key = ContentKey {
        surface: 7,
        commit: 1,
        damage: None,
    };
    for description in [None, Some(ImageDescription::SRGB)] {
        let sampled = gles.in_working_space(source, description.as_ref(), Some(&key));
        assert_eq!(sampled.size(), source.size());
        assert_eq!(gles.colour.held(), 0, "{description:?} draws no picture");
    }
    gles.set_hdr(Some(LEVELS)).expect("an HDR target");
    gles.in_working_space(source, None, Some(&key));
    assert_eq!(gles.colour.held(), 0, "sRGB is the HDR working space's own numbers");
}

#[test]
fn a_picture_is_drawn_again_for_a_new_transform() {
    let Some(mut gles) = renderer() else { return };
    let white = code(TransferFunction::St2084Pq.encode(203.0 / PQ_PEAK));
    let source = gles
        .device
        .texture((1, 1), &[white, white, white, 255])
        .expect("a source texture");
    let key = ContentKey {
        surface: 3,
        commit: 1,
        damage: None,
    };
    let description = hdr10();
    gles.in_working_space(source, Some(&description), Some(&key));
    assert_eq!(gles.colour.held(), 1);
    let sdr = gles
        .device
        .read(gles.colour.picture_of(3).expect("the kept picture"))
        .expect("read back");
    gles.in_working_space(source, Some(&description), Some(&key));
    assert_eq!(gles.colour.held(), 1, "the same commit and transform reuse the picture");
    gles.set_hdr(Some(LEVELS)).expect("an HDR target");
    assert_eq!(gles.colour.held(), 0, "a new working space drops every picture");
    gles.in_working_space(source, Some(&description), Some(&key));
    let picture = gles.colour.picture_of(3).expect("the picture drawn again");
    assert_eq!(picture.storage(), Storage::Rgba16F);
    let hdr = gles.device.read(picture).expect("read back");
    // On an SDR output PQ reference white rolls off below white; on an HDR one it is SDR white exactly.
    assert!((225..245).contains(&sdr[0]), "SDR: {sdr:?}");
    assert!(hdr[0] >= 254, "HDR: {hdr:?}");
}

#[test]
fn an_hdr_output_sends_sdr_white_at_its_level() {
    let Some(mut gles) = renderer() else { return };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::WHITE);
    frame.push_damage(Rect::new(0, 0, 4, 4));
    frame.set_hdr(Some(LEVELS));
    gles.draw(&frame, Scale::IDENTITY).expect("an HDR frame");
    let signal = gles.signal.as_ref().expect("an HDR output has a signal");
    let codes = gles.device.read_ten_bit(signal, (0, 0)).expect("the signal read back");
    let want = (TransferFunction::St2084Pq.encode(203.0 / PQ_PEAK) * 1023.0).round() as u16;
    for (channel, got) in codes[..3].iter().enumerate() {
        assert!(
            got.abs_diff(want) <= 2,
            "channel {channel}: got {got}, PQ of 203 cd/m² is {want}"
        );
    }
    let capture = gles.capture(false).expect("a capture of an HDR output");
    assert_eq!(
        capture.colour_at(0, 0),
        Some([255, 255, 255, 255]),
        "a capture is the SDR picture"
    );
    frame.set_hdr(None);
    gles.draw(&frame, Scale::IDENTITY).expect("back to SDR");
    assert!(gles.signal.is_none(), "an SDR output has no signal");
    assert_eq!(
        gles.capture(false).expect("a capture").colour_at(0, 0),
        Some([255, 255, 255, 255])
    );
}

/// A solid layer over the background of an HDR output reaches both the half-float target and the signal: the black
/// square of the DRM ten-bit scan-out test (`gnoblin-backend-drm` `hdr_scene`), read back from each stage on its own.
#[test]
fn an_hdr_output_draws_a_solid_over_its_background() {
    use gnoblin_render_frame::frame::{Layer, Solid};

    let Some(mut gles) = (match Gles::new(Size::new(16, 16)) {
        Ok(gles) => Some(gles),
        Err(error) => {
            eprintln!("SKIPPED: no GLES context on this machine: {error}");
            None
        }
    }) else {
        return;
    };
    let mut frame = OutputFrame::new();
    frame.set_background(Color::WHITE);
    frame.push_damage(Rect::new(0, 0, 16, 16));
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(8, 8, 8, 8),
        Color::from_rgba8(0, 0, 0, 255),
    )));
    frame.set_hdr(Some(LEVELS));
    gles.draw(&frame, Scale::IDENTITY).expect("an HDR frame");
    // GL rows are bottom first: the picture's (2, 2) is GL (2, 13), and its (12, 12) GL (12, 3).
    let working = gles.device.read_working(&gles.target).expect("the half-float target");
    let at = |x: usize, y: usize| -> [f32; 4] {
        let index = (y * 16 + x) * 4;
        [
            working[index],
            working[index + 1],
            working[index + 2],
            working[index + 3],
        ]
    };
    let (white, black) = (at(2, 13), at(12, 3));
    assert!(
        white[..3].iter().all(|value| (value - 1.0).abs() < 0.01),
        "the background is SDR white (1.0) in the working space: {white:?}"
    );
    assert!(
        black[..3].iter().all(|value| value.abs() < 0.01),
        "the square is black in the working space: {black:?}"
    );
    let signal = gles.signal.as_ref().expect("an HDR output has a signal");
    let white = gles.device.read_ten_bit(signal, (2, 13)).expect("the signal read back");
    let black = gles.device.read_ten_bit(signal, (12, 3)).expect("the signal read back");
    let want = (TransferFunction::St2084Pq.encode(203.0 / PQ_PEAK) * 1023.0).round() as u16;
    assert!(
        white[..3].iter().all(|code| code.abs_diff(want) <= 2),
        "the background is PQ's code for 203 cd/m² ({want}) in the signal: {white:?}"
    );
    assert!(
        black[..3].iter().all(|code| *code < 100),
        "the square is near PQ's black in the signal: {black:?}"
    );
}

/// A ten-bit client buffer (`abgr2101010`) is sampled at ten bits: on an SDR output it draws what the software renderer
/// draws, and on an HDR output two codes one ten-bit step apart stay apart in the half-float target, which an eight-bit
/// texture would have merged.
#[test]
fn a_ten_bit_buffer_keeps_its_ten_bits() {
    use gnoblin_render::Effects;
    use gnoblin_render_frame::frame::{Layer, Surface, SurfaceSource};
    use gnoblin_render_frame::shm_client::{BufferSpec, ShmClient};

    let Some(mut gles) = renderer() else { return };
    let size = Size::new(4, 4);
    // Columns 0 and 1 are grey codes 512 and 513: both 128 in eight bits. Columns 2 and 3 are a colour, two thirds opaque.
    let client = ShmClient::new(vec![BufferSpec::abgr2101010(4, 4, |x, _| match x {
        0 => ([512; 3], 3),
        1 => ([513; 3], 3),
        _ => ([600, 300, 100], 2),
    })]);
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, 4, 4));
    frame.push_layer(Layer::Surface(Surface {
        source: SurfaceSource::Buffer(client.buffer(0).into()),
        src: gnoblin_types::RectF::new(0.0, 0.0, 4.0, 4.0),
        dst: Rect::new(0, 0, 4, 4),
        transform: smithay::utils::Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::default(),
        model: None,
        secure: false,
        content: None,
    }));
    let mut cpu = gnoblin_render_software::Software::new(size).expect("a software renderer");
    cpu.draw(&frame, Scale::IDENTITY).expect("the software frame");
    let want = cpu.screenshot().expect("the software picture");
    gles.draw(&frame, Scale::IDENTITY).expect("the SDR frame");
    let got = gles.screenshot().expect("the GLES picture");
    for y in 0..4 {
        for x in 0..4 {
            let (left, right) = (
                want.colour_at(x, y).expect("a pixel"),
                got.colour_at(x, y).expect("a pixel"),
            );
            for channel in 0..4 {
                assert!(
                    left[channel].abs_diff(right[channel]) <= 1,
                    "({x}, {y}): software {left:?}, GLES {right:?}"
                );
            }
        }
    }
    frame.set_hdr(Some(LEVELS));
    gles.draw(&frame, Scale::IDENTITY).expect("the HDR frame");
    let working = gles.device.read_working(&gles.target).expect("the half-float target");
    // RGBA floats, bottom row first: pixels 0 and 1 of the bottom row.
    assert_ne!(
        working[0], working[4],
        "codes 512 and 513 are one ten-bit step apart in the working space"
    );
}
