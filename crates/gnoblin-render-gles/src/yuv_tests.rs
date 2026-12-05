//! The YUV conversion of `dmabuf.rs` (failure modes 3, 5 and 6).
//!
//! [`the_conversion_pass_applies_the_encodings_matrix`] runs the conversion pass on any GLES context (llvmpipe on the
//! box): the planes are ordinary textures whose first channels hold the codes, and the picture is compared with the
//! matrix applied on the CPU, for every encoding.
//!
//! The others draw real NV12 and P010 buffers: a picture red on its top half and blue on its bottom half. The buffers
//! are made on the machine's first DRM render node with GBM, each plane its own linear buffer object written through
//! GBM's mapping, and joined into one two-plane dmabuf as a client may send it. The box has no `/dev/dri`, so these
//! print SKIPPED there and run on a real GPU (`render-gpu-run.sh`).

use std::sync::Arc;

use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
use smithay::backend::allocator::gbm::{GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::backend::drm::DrmDeviceFd;
use smithay::utils::Transform;

use gnoblin_render::Effects;
use gnoblin_render_frame::frame::{ClientDmabuf, ContentKey, Layer, OutputFrame, Surface, SurfaceSource};
use gnoblin_render_frame::image::Image;
use gnoblin_render_frame::yuv::{Coefficients, Range, YuvEncoding, YuvPlanes};
use gnoblin_types::{Color, Point, Rect, RectF, Scale, Size};

use crate::Gles;

/// The picture's side, in pixels: even, so the chroma planes are a whole half.
const SIDE: u32 = 8;

/// One colour as 8-bit Y, Cb and Cr codes.
type Yuv = [u8; 3];

/// Red in BT.601 narrow range: Y 81, Cb 90, Cr 240, which the matrix takes back to (254, 0, 0).
const RED: Yuv = [81, 90, 240];
/// Blue in BT.601 narrow range: Y 41, Cb 240, Cr 110, which the matrix takes back to (0, 0, 255).
const BLUE: Yuv = [41, 240, 110];
/// Red in BT.709 full range: Y 54, Cb 99, Cr 255. Read as BT.601 narrow range it is not red.
const RED_709_FULL: Yuv = [54, 99, 255];

const HD_FULL: YuvEncoding = YuvEncoding {
    coefficients: Coefficients::Bt709,
    range: Range::Full,
};

/// What the matrix makes of 8-bit `codes` on the CPU, as 8-bit RGB.
fn on_cpu(encoding: YuvEncoding, codes: Yuv) -> [u8; 3] {
    let planes = YuvPlanes::of(Fourcc::Nv12).expect("NV12 has two planes");
    let samples = codes.map(|code| f32::from(code) / 255.0);
    encoding.matrix(planes).map(|row| {
        let value = row[0] * samples[0] + row[1] * samples[1] + row[2] * samples[2] + row[3];
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

/// Panics unless `got` is `want` within the rounding of a GPU conversion, and opaque.
fn assert_rgb(got: [u8; 4], want: [u8; 3], what: &str) {
    assert!(
        got[..3].iter().zip(want).all(|(got, want)| got.abs_diff(want) <= 3) && got[3] == 255,
        "{what}: got {got:?}, want {want:?}"
    );
}

#[test]
fn the_conversion_pass_applies_the_encodings_matrix() {
    let Ok(mut gles) = Gles::new(Size::new(4, 4)) else {
        eprintln!("SKIPPED: no GLES context on this machine");
        return;
    };
    let planes = YuvPlanes::of(Fourcc::Nv12).expect("NV12 has two planes");
    // A 4x2 picture, its left half `left` and its right half `right`; one chroma texel per half. The second luma row is
    // darker (`ROW_STEP` less Y), so the picture's first memory row must be the luma plane's first row: the order a
    // direct import keeps, which the layer's mapping assumes.
    const ROW_STEP: u8 = 30;
    let row_codes = |colour: Yuv, y: u8| [colour[0] - ROW_STEP * y, colour[1], colour[2]];
    let (left, right) = (RED, RED_709_FULL);
    let luma: Vec<u8> = (0..2u8)
        .flat_map(|y| [left, left, right, right].map(|colour| row_codes(colour, y)))
        .flat_map(|colour| [colour[0], 0, 0, 255])
        .collect();
    let chroma: Vec<u8> = [left, right]
        .iter()
        .flat_map(|colour| [colour[1], colour[2], 0, 255])
        .collect();
    let luma = gles.device.texture((4, 2), &luma).expect("a luma texture");
    let chroma = gles.device.texture((2, 1), &chroma).expect("a chroma texture");
    for encoding in [
        YuvEncoding::default(),
        HD_FULL,
        YuvEncoding {
            coefficients: Coefficients::Bt2020,
            range: Range::Narrow,
        },
    ] {
        let picture = gles
            .convert_planes(luma, chroma, Size::new(4, 2), encoding, planes)
            .expect("the planes converted");
        let bytes = gles
            .device
            .read_texture(picture.texture())
            .expect("the picture read back");
        gles.device.release(picture);
        // The outer columns read one chroma texel each; the inner two blend both, as a bilinear upsample does.
        for (x, codes) in [(0usize, left), (3, right)] {
            for y in 0..2u8 {
                let at = (usize::from(y) * 4 + x) * 4;
                let got: [u8; 4] = bytes[at..at + 4].try_into().expect("a pixel");
                assert_rgb(
                    got,
                    on_cpu(encoding, row_codes(codes, y)),
                    &format!("{encoding:?} at ({x}, {y})"),
                );
            }
        }
    }
    assert_eq!(
        on_cpu(YuvEncoding::default(), RED),
        [254, 0, 0],
        "the default is BT.601 narrow"
    );
    assert_eq!(
        on_cpu(HD_FULL, RED_709_FULL),
        [254, 0, 0],
        "BT.709 full-range red is red in its own matrix"
    );
    assert_eq!(
        on_cpu(YuvEncoding::default(), RED_709_FULL),
        [247, 0, 0],
        "and a duller red in the default's"
    );
}

/// The first DRM render node of this machine, opened, or `None` where there is none. A render node is never a KMS node,
/// so a test on it cannot take DRM master or touch what the screen shows.
fn render_node() -> Option<DrmDeviceFd> {
    let mut nodes: Vec<std::path::PathBuf> = std::fs::read_dir("/dev/dri")
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(nodes.first()?)
        .ok()?;
    Some(DrmDeviceFd::new(smithay::utils::DeviceFd::from(
        std::os::fd::OwnedFd::from(file),
    )))
}

/// A GPU renderer on the render node and its GBM device, or `None` (printed) where the machine has none.
fn gpu() -> Option<(GbmDevice<DrmDeviceFd>, Gles)> {
    let Some(node) = render_node() else {
        eprintln!("SKIPPED: no DRM render node on this machine");
        return None;
    };
    let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
    let display = match crate::egl::gbm_display(&gbm) {
        Ok(display) => display,
        Err(error) => {
            eprintln!("SKIPPED: no EGL display on the GBM device: {error}");
            return None;
        }
    };
    let gles = Gles::on_display(&display, Size::new(SIDE, SIDE)).expect("a GLES context on the GPU");
    Some((gbm, gles))
}

/// The two-plane buffer of `code` (NV12 or P010), `SIDE` square, with `top` over its top half and `bottom` under it.
pub(crate) fn yuv_buffer(gbm: &GbmDevice<DrmDeviceFd>, code: Fourcc, top: Yuv, bottom: Yuv) -> Dmabuf {
    // P010 keeps each 10-bit sample in the high bits of a little-endian 16-bit word; an 8-bit code is the 10-bit one
    // divided by four.
    let wide = code == Fourcc::P010;
    let sample = |value: u8| -> Vec<u8> {
        if wide {
            ((u16::from(value) << 2) << 6).to_le_bytes().to_vec()
        } else {
            vec![value]
        }
    };
    let half = SIDE / 2;
    let luma: Vec<Vec<u8>> = (0..SIDE)
        .map(|row| {
            let colour = if row < half { top } else { bottom };
            (0..SIDE).flat_map(|_| sample(colour[0])).collect()
        })
        .collect();
    let chroma: Vec<Vec<u8>> = (0..half)
        .map(|row| {
            let colour = if row < half / 2 { top } else { bottom };
            (0..half)
                .flat_map(|_| [sample(colour[1]), sample(colour[2])].concat())
                .collect()
        })
        .collect();
    let planes = YuvPlanes::of(code).expect("a two-plane format");
    let mut builder = Dmabuf::builder((SIDE as i32, SIDE as i32), code, Modifier::Linear, DmabufFlags::empty());
    for (rows, format, width) in [(&luma, planes.luma, SIDE), (&chroma, planes.chroma, half)] {
        let mut plane = gbm
            .create_buffer_object::<()>(width, rows.len() as u32, format, GbmBufferFlags::LINEAR)
            .expect("a linear buffer object for a plane");
        plane
            .map_mut(0, 0, width, rows.len() as u32, |mapping| {
                let stride = mapping.stride() as usize;
                let memory = mapping.buffer_mut();
                for (index, row) in rows.iter().enumerate() {
                    memory[index * stride..index * stride + row.len()].copy_from_slice(row);
                }
            })
            .expect("the plane mapped for writing");
        let stride = plane.stride();
        let fd = plane.fd().expect("the plane as a dmabuf");
        assert!(builder.add_plane(fd, 0, stride), "a plane added");
    }
    builder.build().expect("a dmabuf of two planes")
}

/// A frame that shows `dmabuf`, read as `encoding`, over the whole output as commit `commit` of surface 7.
fn showing(dmabuf: &Dmabuf, encoding: YuvEncoding, commit: u64) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::from_rgba8(0, 255, 0, 255));
    frame.push_damage(Rect::new(0, 0, SIDE, SIDE));
    frame.push_layer(Layer::Surface(Surface {
        source: SurfaceSource::Dmabuf(ClientDmabuf::new(dmabuf.clone(), encoding)),
        src: RectF {
            x: 0.0,
            y: 0.0,
            width: f64::from(SIDE),
            height: f64::from(SIDE),
        },
        dst: Rect::new(0, 0, SIDE, SIDE),
        transform: Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::new(),
        model: None,
        secure: false,
        content: Some(Arc::new(ContentKey {
            surface: 7,
            commit,
            damage: None,
        })),
    }));
    frame
}

/// Panics unless the pixel at `(x, y)` of `image` is `want` within the rounding of two conversions.
fn assert_colour(image: &Image, x: i32, y: i32, want: [u8; 3], what: &str) {
    let pixel = image.pixel(Point::new(x, y)).expect("a pixel of the picture");
    assert_rgb(pixel, want, &format!("{what} at ({x}, {y})"));
}

/// Draws the red-over-blue buffer of `code` and checks the picture is upright and in the right colours, and that a
/// capture refuses to write into the buffer while a read of it shows the converted picture.
fn draws_upright(code: Fourcc) {
    let Some((gbm, mut gles)) = gpu() else { return };
    assert!(
        gles.dmabuf_formats().iter().any(|format| format.code == code),
        "{code:?} is offered to clients"
    );
    let dmabuf = yuv_buffer(&gbm, code, RED, BLUE);
    gles.import_dmabuf(&dmabuf).expect("the buffer's planes import");
    gles.draw(&showing(&dmabuf, YuvEncoding::default(), 1), Scale::integral(1))
        .expect("drawn");
    let shown = gles.screenshot().expect("the frame read back");
    assert_colour(&shown, 3, 1, [254, 0, 0], "the top half");
    assert_colour(&shown, 3, 6, [0, 0, 255], "the bottom half");
    let read = gles.read_dmabuf(&dmabuf).expect("the buffer read as a picture");
    assert_colour(&read, 3, 1, [254, 0, 0], "the buffer's top half");
    assert_colour(&read, 3, 6, [0, 0, 255], "the buffer's bottom half");
    assert_eq!(
        gles.copy_frame_into_dmabuf(&dmabuf, Rect::new(0, 0, SIDE, SIDE), Point::new(0, 0), false),
        Err(gnoblin_render_frame::error::RenderError::Unavailable),
        "a capture is never written into a YUV buffer"
    );
}

#[test]
fn an_nv12_buffer_is_drawn_upright_in_its_colours() {
    draws_upright(Fourcc::Nv12);
}

#[test]
fn a_p010_buffer_is_drawn_upright_in_its_colours() {
    draws_upright(Fourcc::P010);
}

#[test]
fn a_buffer_is_read_in_the_encoding_its_surface_was_given() {
    let Some((gbm, mut gles)) = gpu() else { return };
    let dmabuf = yuv_buffer(&gbm, Fourcc::Nv12, RED_709_FULL, RED_709_FULL);
    gles.draw(&showing(&dmabuf, HD_FULL, 1), Scale::integral(1))
        .expect("drawn");
    let hinted = gles.screenshot().expect("the frame read back");
    assert_colour(&hinted, 4, 4, on_cpu(HD_FULL, RED_709_FULL), "BT.709 full range");
    gles.draw(&showing(&dmabuf, YuvEncoding::default(), 2), Scale::integral(1))
        .expect("drawn");
    let default = gles.screenshot().expect("the frame read back");
    let want = on_cpu(YuvEncoding::default(), RED_709_FULL);
    assert_colour(&default, 4, 4, want, "the default, BT.601 narrow range");
    assert_ne!(
        want,
        on_cpu(HD_FULL, RED_709_FULL),
        "the two encodings differ on these codes"
    );
}

#[test]
fn a_conversion_is_kept_for_its_commit_and_made_again_for_the_next() {
    let Some((gbm, mut gles)) = gpu() else { return };
    let red = yuv_buffer(&gbm, Fourcc::Nv12, RED, RED);
    let blue = yuv_buffer(&gbm, Fourcc::Nv12, BLUE, BLUE);
    gles.draw(&showing(&red, YuvEncoding::default(), 1), Scale::integral(1))
        .expect("drawn");
    // The same commit names the same pixels, so the picture made for it is drawn even though this buffer differs:
    // what proves the buffer was not converted again.
    gles.draw(&showing(&blue, YuvEncoding::default(), 1), Scale::integral(1))
        .expect("drawn");
    let kept = gles.screenshot().expect("the frame read back");
    assert_colour(&kept, 4, 4, [254, 0, 0], "the same commit");
    assert_eq!(gles.conversions.held(), 1, "one surface, one picture");
    gles.draw(&showing(&blue, YuvEncoding::default(), 2), Scale::integral(1))
        .expect("drawn");
    let next = gles.screenshot().expect("the frame read back");
    assert_colour(&next, 4, 4, [0, 0, 255], "the next commit");
    assert_eq!(gles.conversions.held(), 1, "the next commit replaces the picture");
    // A frame that no longer draws the surface gives its picture back.
    let mut empty = OutputFrame::new();
    empty.set_background(Color::from_rgba8(0, 255, 0, 255));
    empty.push_damage(Rect::new(0, 0, SIDE, SIDE));
    gles.draw(&empty, Scale::integral(1)).expect("drawn");
    assert_eq!(gles.conversions.held(), 0, "a surface no frame draws keeps no picture");
}
