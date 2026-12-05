//! Colour management on Vulkan (`colour.rs`, failure modes 1 to 5), on any device (lavapipe on the box).

use gnoblin_render_frame::colour::{HdrLevels, ImageDescription, PQ_PEAK, Primaries, TransferFunction};
use gnoblin_render_frame::frame::{ClientBuffer, ContentKey};
use gnoblin_render_frame::golden;

use super::*;

/// A 1000 cd/m² display with SDR white at 203.
const LEVELS: HdrLevels = HdrLevels {
    sdr_white: 203,
    min: 500,
    peak: 1000,
};

/// Display P3 content: the sRGB curve on wider primaries.
const P3: ImageDescription = ImageDescription {
    primaries: Primaries::DISPLAY_P3,
    ..ImageDescription::SRGB
};

/// HDR10 content mastered to 1000 cd/m².
fn hdr10() -> ImageDescription {
    ImageDescription {
        transfer: TransferFunction::St2084Pq,
        primaries: Primaries::BT2020,
        luminances: ImageDescription::default_luminances(TransferFunction::St2084Pq),
        max_content: Some(1000.0),
    }
}

/// A frame of a 4 by 4 output that shows `buffer` meaning `description`, as commit `commit` of surface 9.
fn described(buffer: &ShmClient, description: Option<ImageDescription>, commit: u64) -> OutputFrame {
    let mut frame = frame(Color::BLACK, Size::new(4, 4));
    frame.push_layer(Layer::Surface(Surface {
        source: SurfaceSource::Buffer(ClientBuffer::new(buffer.buffer(0)).with_colour(description)),
        src: RectF {
            x: 0.0,
            y: 0.0,
            width: 4.0,
            height: 4.0,
        },
        dst: Rect::new(0, 0, 4, 4),
        transform: Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::new(),
        model: None,
        secure: false,
        content: Some(std::sync::Arc::new(ContentKey {
            surface: 9,
            commit,
            damage: None,
        })),
    }));
    frame
}

#[test]
fn described_surfaces_match_their_goldens() {
    let mut vulkan = None;
    golden::check_cases("Vulkan", &golden::COLOUR_CASES, |frame| {
        let vulkan = vulkan.get_or_insert_with(|| renderer(golden::SIZE)).as_mut()?;
        vulkan.draw(frame, Scale::IDENTITY).expect("the frame");
        let image = vulkan.screenshot().expect("a readback");
        clean(vulkan);
        Some(image)
    });
}

#[test]
fn an_srgb_surface_is_not_converted() {
    let Some(mut vulkan) = renderer(Size::new(4, 4)) else {
        return;
    };
    let client = ShmClient::new(vec![BufferSpec::xrgb(4, 4, |_, _| [200, 100, 50, 255])]);
    for (commit, description) in [None, Some(ImageDescription::SRGB)].into_iter().enumerate() {
        vulkan
            .draw(&described(&client, description, commit as u64 + 1), Scale::IDENTITY)
            .expect("the frame");
        assert_eq!(vulkan.colour.held(), 0, "{description:?} draws no picture");
        let image = vulkan.screenshot().expect("a readback");
        assert_eq!(
            image.colour_at(1, 1),
            Some([200, 100, 50, 255]),
            "{description:?} is its bytes"
        );
    }
    let mut frame = described(&client, None, 3);
    frame.set_hdr(Some(LEVELS));
    vulkan.draw(&frame, Scale::IDENTITY).expect("an HDR frame");
    assert_eq!(vulkan.colour.held(), 0, "sRGB is the HDR working space's own numbers");
    assert_eq!(
        vulkan.screenshot().expect("a readback").colour_at(1, 1),
        Some([200, 100, 50, 255]),
        "and an HDR output's capture shows it as it is"
    );
    clean(&vulkan);
}

#[test]
fn a_picture_is_kept_for_its_commit_and_transform() {
    let Some(mut vulkan) = renderer(Size::new(4, 4)) else {
        return;
    };
    let white = (TransferFunction::St2084Pq.encode(203.0 / PQ_PEAK) * 255.0).round() as u8;
    let client = ShmClient::new(vec![BufferSpec::xrgb(4, 4, |_, _| [white, white, white, 255])]);
    let submits = |vulkan: &Vulkan| vulkan.stats().submits;
    vulkan
        .draw(&described(&client, Some(hdr10()), 1), Scale::IDENTITY)
        .expect("the frame");
    assert_eq!(vulkan.colour.held(), 1);
    let sdr = vulkan
        .screenshot()
        .expect("a readback")
        .colour_at(1, 1)
        .expect("a pixel");
    // On an SDR output PQ reference white rolls off below white.
    assert!((225..245).contains(&sdr[0]), "SDR: {sdr:?}");
    let before = submits(&vulkan);
    vulkan
        .draw(&described(&client, Some(hdr10()), 1), Scale::IDENTITY)
        .expect("the same commit again");
    assert_eq!(
        vulkan.colour.held(),
        1,
        "the same commit and transform reuse the picture"
    );
    assert_eq!(submits(&vulkan), before + 1, "one frame, no conversion of its own");
    vulkan
        .draw(&described(&client, Some(P3), 2), Scale::IDENTITY)
        .expect("a new description");
    assert_eq!(vulkan.colour.held(), 1, "the surface keeps one picture");
    let mut frame = described(&client, Some(hdr10()), 3);
    frame.set_hdr(Some(LEVELS));
    vulkan.draw(&frame, Scale::IDENTITY).expect("an HDR frame");
    assert_eq!(
        vulkan.colour.held(),
        1,
        "the picture is drawn again in the HDR working space"
    );
    let hdr = vulkan
        .screenshot()
        .expect("a readback")
        .colour_at(1, 1)
        .expect("a pixel");
    // On an HDR output PQ reference white is SDR white exactly.
    assert!(hdr[0] >= 254, "HDR: {hdr:?}");
    vulkan
        .draw(&frame_with_nothing(), Scale::IDENTITY)
        .expect("a frame without the surface");
    assert_eq!(
        vulkan.colour.held(),
        0,
        "a surface no frame draws gives its picture back"
    );
    clean(&vulkan);
}

/// An HDR frame of the 4 by 4 output with nothing but its background.
fn frame_with_nothing() -> OutputFrame {
    let mut frame = frame(Color::BLACK, Size::new(4, 4));
    frame.set_hdr(Some(LEVELS));
    frame
}

#[test]
fn an_hdr_output_sends_sdr_white_at_its_level() {
    let Some(mut vulkan) = renderer(Size::new(4, 4)) else {
        return;
    };
    let mut frame = frame(Color::WHITE, Size::new(4, 4));
    frame.set_hdr(Some(LEVELS));
    vulkan.draw(&frame, Scale::IDENTITY).expect("an HDR frame");
    let signal = vulkan.signal.as_ref().expect("an HDR output has a signal").image.raw();
    let bytes = vulkan
        .read_back(signal, Size::new(4, 4), super::super::frame::Resting::signal(), 4)
        .expect("the signal read back");
    let word = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    // A2B10G10R10: red in the low ten bits, then green, then blue.
    let codes = [word & 0x3ff, (word >> 10) & 0x3ff, (word >> 20) & 0x3ff];
    let want = (TransferFunction::St2084Pq.encode(203.0 / PQ_PEAK) * 1023.0).round() as u32;
    for (channel, got) in codes.iter().enumerate() {
        assert!(
            got.abs_diff(want) <= 2,
            "channel {channel}: got {got}, PQ of 203 cd/m² is {want}"
        );
    }
    assert_eq!(
        vulkan
            .capture(false)
            .expect("a capture of an HDR output")
            .colour_at(0, 0),
        Some([255, 255, 255, 255]),
        "a capture is the SDR picture"
    );
    frame.set_hdr(None);
    vulkan.draw(&frame, Scale::IDENTITY).expect("back to SDR");
    assert!(vulkan.signal.is_none(), "an SDR output has no signal");
    assert_eq!(
        vulkan.capture(false).expect("a capture").colour_at(0, 0),
        Some([255, 255, 255, 255])
    );
    clean(&vulkan);
}

/// A ten-bit client buffer (`abgr2101010`) is sampled at ten bits: on an SDR output it draws what the software renderer
/// draws (pixman reads ten bits too, and both round into the eight-bit target), and on an HDR output two codes one
/// ten-bit step apart stay apart in the half-float target, which an eight-bit texture would have merged.
#[test]
fn a_ten_bit_buffer_keeps_its_ten_bits() {
    let size = Size::new(4, 4);
    let Some(mut vulkan) = renderer(size) else {
        return;
    };
    // Columns 0 and 1 are grey codes 512 and 513: both 128 in eight bits. Columns 2 and 3 are a colour, half opaque.
    let client = ShmClient::new(vec![BufferSpec::abgr2101010(4, 4, |x, _| match x {
        0 => ([512; 3], 3),
        1 => ([513; 3], 3),
        _ => ([600, 300, 100], 2),
    })]);
    let mut frame = frame(Color::BLACK, size);
    frame.push_layer(surface(
        &client,
        0,
        RectF::new(0.0, 0.0, 4.0, 4.0),
        Rect::new(0, 0, 4, 4),
        1.0,
        Color::WHITE,
    ));
    let mut cpu = software(size);
    cpu.draw(&frame, Scale::IDENTITY).expect("the software frame");
    vulkan.draw(&frame, Scale::IDENTITY).expect("the SDR frame");
    assert_close(
        "a ten-bit buffer",
        &cpu.screenshot().expect("the software picture"),
        &vulkan.screenshot().expect("the Vulkan picture"),
        1,
    );
    frame.set_hdr(Some(LEVELS));
    vulkan.draw(&frame, Scale::IDENTITY).expect("the HDR frame");
    let target = vulkan.target.image.raw();
    let halves = vulkan
        .read_back(target, size, super::super::frame::Resting::attachment(), 8)
        .expect("the half-float target read back");
    let red = |x: usize| u16::from_ne_bytes([halves[x * 8], halves[x * 8 + 1]]);
    assert_ne!(
        red(0),
        red(1),
        "codes 512 and 513 are one ten-bit step apart in the working space"
    );
    clean(&vulkan);
}
