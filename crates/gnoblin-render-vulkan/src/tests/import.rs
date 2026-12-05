//! GPU import of real GPU buffers (`import.rs`): a tiled ARGB8888 buffer, a linear one, and NV12 and P010 buffers, made
//! with GBM on the machine's first render node, drawn by a Vulkan device on that node and read back.
//!
//! The box has no `/dev/dri` and its lavapipe no modifier import, so these print SKIPPED there and run on a real GPU
//! (`render-gpu-run.sh`). A device with no import on the node (lavapipe) skips them too: it has no device on a render node.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use smithay::backend::allocator::dmabuf::{AsDmabuf as _, Dmabuf, DmabufFlags};
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Allocator as _, Buffer as _, Fourcc, Modifier};
use smithay::backend::drm::DrmDeviceFd;

use gnoblin_render_frame::frame::{ClientDmabuf, ContentKey};
use gnoblin_render_frame::yuv::{Coefficients, Range, YuvEncoding, YuvPlanes};

use super::*;

/// The picture's side, in pixels.
const EDGE: u32 = 16;

/// The machine's first DRM render node, opened, and its `dev_t`; `None` where there is none. A render node is never a
/// KMS node, so nothing here can take DRM master or touch what the screen shows.
pub(super) fn render_node() -> Option<(DrmDeviceFd, u64)> {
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
    let rdev = rustix::fs::fstat(&file).ok()?.st_rdev;
    Some((
        DrmDeviceFd::new(smithay::utils::DeviceFd::from(OwnedFd::from(file))),
        rdev,
    ))
}

/// GBM and a Vulkan device on the same render node that imports dmabufs as images, or `None` (printed) where there is
/// none.
fn gpu() -> Option<(GbmDevice<DrmDeviceFd>, Vulkan)> {
    let Some((node, rdev)) = render_node() else {
        println!("SKIPPED: no DRM render node on this machine");
        return None;
    };
    let options = VulkanOptions {
        device: DeviceChoice::RenderNode(rdev),
        ..options()
    };
    let vulkan = match Vulkan::with_options(Size::new(EDGE, EDGE), &options) {
        Ok(vulkan) => vulkan,
        Err(error) => {
            println!("SKIPPED: no Vulkan device on the render node: {error}");
            return None;
        }
    };
    if !vulkan.dmabuf_formats().iter().any(|format| format.code == Fourcc::Nv12) {
        println!("SKIPPED: {} imports no dmabuf as an image", vulkan.device().name);
        return None;
    }
    let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
    Some((gbm, vulkan))
}

/// A frame that shows `dmabuf`, read as `encoding`, over the whole output as commit `commit` of `surface`.
fn showing(dmabuf: &Dmabuf, encoding: YuvEncoding, surface: u64, commit: u64) -> OutputFrame {
    let mut frame = frame(Color::BLACK, Size::new(EDGE, EDGE));
    frame.push_layer(Layer::Surface(Surface {
        source: SurfaceSource::Dmabuf(ClientDmabuf::new(dmabuf.clone(), encoding)),
        src: RectF::new(0.0, 0.0, f64::from(EDGE), f64::from(EDGE)),
        dst: Rect::new(0, 0, EDGE, EDGE),
        transform: Transform::Normal,
        opacity: 1.0,
        tint: Color::WHITE,
        corner_radius: 0.0,
        silhouette: None,
        effects: Effects::new(),
        model: None,
        secure: false,
        content: Some(Arc::new(ContentKey {
            surface,
            commit,
            damage: None,
        })),
    }));
    frame
}

/// Panics unless `got` is `want` within the rounding of a conversion, and opaque.
fn assert_rgb(got: Option<[u8; 4]>, want: [u8; 3], what: &str) {
    let got = got.expect("a pixel of the picture");
    assert!(
        got[..3].iter().zip(want).all(|(got, want)| got.abs_diff(want) <= 3) && got[3] == 255,
        "{what}: got {got:?}, want {want:?}"
    );
}

/// An ARGB8888 buffer allocated by GBM in one of `modifiers`, holding a green top row over red on the left half and blue
/// on the right, written through GBM's mapping (which detiles).
fn argb_buffer(gbm: &GbmDevice<DrmDeviceFd>, modifiers: &[Modifier]) -> Option<Dmabuf> {
    let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING);
    let mut buffer = match allocator.create_buffer(EDGE, EDGE, Fourcc::Argb8888, modifiers) {
        Ok(buffer) => buffer,
        Err(error) => {
            println!("SKIPPED: GBM allocates no ARGB8888 buffer in {modifiers:?}: {error}");
            return None;
        }
    };
    buffer
        .map_mut(0, 0, EDGE, EDGE, |mapping| {
            let stride = mapping.stride() as usize;
            let memory = mapping.buffer_mut();
            for y in 0..EDGE as usize {
                for x in 0..EDGE as usize {
                    // Blue, green, red, alpha in memory.
                    let pixel = if y == 0 {
                        [0, 255, 0, 255]
                    } else if x < EDGE as usize / 2 {
                        [0, 0, 255, 255]
                    } else {
                        [255, 0, 0, 255]
                    };
                    memory[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&pixel);
                }
            }
        })
        .expect("the buffer mapped for writing");
    Some(buffer.export().expect("the buffer as a dmabuf"))
}

#[test]
fn tiled_and_linear_rgb_buffers_are_imported_on_the_gpu() {
    let Some((gbm, mut vulkan)) = gpu() else { return };
    let offered: Vec<Modifier> = vulkan
        .dmabuf_formats()
        .iter()
        .filter(|format| format.code == Fourcc::Argb8888)
        .map(|format| format.modifier)
        .collect();
    let tiled: Vec<Modifier> = offered
        .iter()
        .copied()
        .filter(|modifier| *modifier != Modifier::Linear)
        .collect();
    println!("ARGB8888 modifiers offered: {offered:?}");
    assert!(
        !tiled.is_empty(),
        "a GPU with modifier import offers a tiled ARGB8888 layout"
    );
    assert!(
        vulkan
            .capture_formats()
            .iter()
            .all(|format| format.modifier == Modifier::Linear),
        "a capture is offered linear buffers only"
    );
    for (surface, modifiers) in [(1, tiled), (2, vec![Modifier::Linear])] {
        let Some(buffer) = argb_buffer(&gbm, &modifiers) else {
            continue;
        };
        println!(
            "drawing ARGB8888 in {:?} with {} plane(s)",
            buffer.format().modifier,
            buffer.num_planes()
        );
        vulkan.import_dmabuf(&buffer).expect("the buffer imports");
        vulkan
            .draw(&showing(&buffer, YuvEncoding::default(), surface, 1), Scale::IDENTITY)
            .expect("the frame");
        let image = vulkan.screenshot().expect("a readback");
        let what = format!("{:?}", buffer.format().modifier);
        assert_rgb(image.colour_at(3, 0), [0, 255, 0], &format!("{what}: the top row"));
        assert_rgb(image.colour_at(3, 8), [255, 0, 0], &format!("{what}: the left half"));
        assert_rgb(image.colour_at(12, 8), [0, 0, 255], &format!("{what}: the right half"));
    }
    clean(&vulkan);
}

/// One colour as 8-bit Y, Cb and Cr codes.
type Yuv = [u8; 3];

/// Red and blue in BT.601 narrow range.
const RED: Yuv = [81, 90, 240];
const BLUE: Yuv = [41, 240, 110];
/// Red in BT.709 full range.
const RED_709_FULL: Yuv = [54, 99, 255];

/// The two-plane buffer of `code`, `EDGE` square, `top` over its top half and `bottom` under it; each plane its own
/// linear buffer object, as a decoder may hand them over.
fn yuv_buffer(gbm: &GbmDevice<DrmDeviceFd>, code: Fourcc, top: Yuv, bottom: Yuv) -> Dmabuf {
    let wide = code == Fourcc::P010;
    let sample = |value: u8| -> Vec<u8> {
        if wide {
            ((u16::from(value) << 2) << 6).to_le_bytes().to_vec()
        } else {
            vec![value]
        }
    };
    let half = EDGE / 2;
    let luma: Vec<Vec<u8>> = (0..EDGE)
        .map(|row| {
            let colour = if row < half { top } else { bottom };
            (0..EDGE).flat_map(|_| sample(colour[0])).collect()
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
    let mut builder = Dmabuf::builder((EDGE as i32, EDGE as i32), code, Modifier::Linear, DmabufFlags::empty());
    for (rows, format, width) in [(&luma, planes.luma, EDGE), (&chroma, planes.chroma, half)] {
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

/// What the shared matrix makes of 8-bit `codes`.
fn on_cpu(encoding: YuvEncoding, codes: Yuv) -> [u8; 3] {
    let planes = YuvPlanes::of(Fourcc::Nv12).expect("NV12 has two planes");
    let samples = codes.map(|code| f32::from(code) / 255.0);
    encoding.matrix(planes).map(|row| {
        let value = row[0] * samples[0] + row[1] * samples[1] + row[2] * samples[2] + row[3];
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

#[test]
fn nv12_and_p010_buffers_are_converted_on_the_gpu_upright() {
    let Some((gbm, mut vulkan)) = gpu() else { return };
    for (surface, code) in [(1, Fourcc::Nv12), (2, Fourcc::P010)] {
        assert!(
            vulkan.dmabuf_formats().contains(&smithay::backend::allocator::Format {
                code,
                modifier: Modifier::Linear
            }),
            "linear {code:?} is offered"
        );
        let buffer = yuv_buffer(&gbm, code, RED, BLUE);
        vulkan.import_dmabuf(&buffer).expect("the buffer's planes import");
        vulkan
            .draw(&showing(&buffer, YuvEncoding::default(), surface, 1), Scale::IDENTITY)
            .expect("the frame");
        let image = vulkan.screenshot().expect("a readback");
        assert_rgb(image.colour_at(5, 2), [254, 0, 0], &format!("{code:?}: the top half"));
        assert_rgb(
            image.colour_at(5, 13),
            [0, 0, 255],
            &format!("{code:?}: the bottom half"),
        );
        assert_eq!(
            vulkan.copy_frame_into_dmabuf(&buffer, false),
            Err(gnoblin_render_frame::error::RenderError::Unsupported),
            "{code:?}: a capture is never written into a YUV buffer"
        );
    }
    clean(&vulkan);
}

#[test]
fn a_yuv_buffer_is_read_in_its_surfaces_encoding() {
    let Some((gbm, mut vulkan)) = gpu() else { return };
    let buffer = yuv_buffer(&gbm, Fourcc::Nv12, RED_709_FULL, RED_709_FULL);
    let hd = YuvEncoding {
        coefficients: Coefficients::Bt709,
        range: Range::Full,
    };
    vulkan
        .draw(&showing(&buffer, hd, 1, 1), Scale::IDENTITY)
        .expect("the frame");
    let hinted = vulkan.screenshot().expect("a readback");
    assert_rgb(hinted.colour_at(8, 8), on_cpu(hd, RED_709_FULL), "BT.709 full range");
    // The same buffer in a later commit read in the default encoding: the encoding is part of the commit.
    vulkan
        .draw(&showing(&buffer, YuvEncoding::default(), 1, 2), Scale::IDENTITY)
        .expect("the frame");
    let default = vulkan.screenshot().expect("a readback");
    assert_rgb(
        default.colour_at(8, 8),
        on_cpu(YuvEncoding::default(), RED_709_FULL),
        "the default, BT.601 narrow range",
    );
    clean(&vulkan);
}
