//! Scan-out on the GPU (`scanout.rs`): real XRGB8888 buffers made with GBM on the machine's first render node, in each
//! modifier the device writes, imported as images, written with the frame by a blit and read back through GBM's mapping
//! (which detiles) once the write's `sync_file` has signalled.
//!
//! The box has no `/dev/dri` and its lavapipe no modifier import, so these print SKIPPED there and run on a real GPU
//! (`render-gpu-run.sh`).

use std::time::Duration;

use smithay::backend::allocator::dmabuf::AsDmabuf as _;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBuffer, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Allocator as _, Buffer as _, Fourcc, Modifier};
use smithay::backend::drm::DrmDeviceFd;

use gnoblin_types::Orientation;

use super::import::render_node;
use super::*;

/// GBM and a Vulkan device of `size` on the same render node that writes scan-out buffers as images, or `None`
/// (printed) where there is none.
fn gpu(size: Size) -> Option<(GbmDevice<DrmDeviceFd>, Vulkan)> {
    let Some((node, rdev)) = render_node() else {
        println!("SKIPPED: no DRM render node on this machine");
        return None;
    };
    let options = VulkanOptions {
        device: DeviceChoice::RenderNode(rdev),
        ..options()
    };
    let vulkan = match Vulkan::with_options(size, &options) {
        Ok(vulkan) => vulkan,
        Err(error) => {
            println!("SKIPPED: no Vulkan device on the render node: {error}");
            return None;
        }
    };
    if vulkan.scanout_modifiers(Fourcc::Xrgb8888).is_empty() {
        println!(
            "SKIPPED: {} writes no XRGB8888 buffer as an image",
            vulkan.device().name
        );
        return None;
    }
    let gbm = GbmDevice::new(node).expect("a GBM device on the render node");
    Some((gbm, vulkan))
}

/// An XRGB8888 buffer of `size` in one of `modifiers`, or `None` (printed) when GBM makes none.
fn buffer(gbm: &GbmDevice<DrmDeviceFd>, size: Size, modifiers: &[Modifier]) -> Option<GbmBuffer> {
    let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING);
    match allocator.create_buffer(size.width, size.height, Fourcc::Xrgb8888, modifiers) {
        Ok(buffer) => Some(buffer),
        Err(error) => {
            println!("SKIPPED: GBM allocates no XRGB8888 buffer in {modifiers:?}: {error}");
            None
        }
    }
}

/// The buffer's pixels as red, green, blue, row by row, read through GBM's mapping.
fn read(buffer: &GbmBuffer, size: Size) -> Vec<[u8; 3]> {
    buffer
        .map(0, 0, size.width, size.height, |mapping| {
            let stride = mapping.stride() as usize;
            let memory = mapping.buffer();
            let mut pixels = Vec::with_capacity(size.width as usize * size.height as usize);
            for y in 0..size.height as usize {
                for x in 0..size.width as usize {
                    // XRGB8888 is blue, green, red, padding in memory.
                    let at = y * stride + x * 4;
                    pixels.push([memory[at + 2], memory[at + 1], memory[at]]);
                }
            }
            pixels
        })
        .expect("the buffer mapped for reading")
}

/// Waits for a write's `sync_file`, when there is one.
fn settle(fence: Option<std::os::fd::OwnedFd>) {
    if let Some(fence) = fence {
        wait_for_writer(&fence, Duration::from_secs(10)).expect("the write signals its sync_file");
    }
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn a_frame_is_written_into_a_tiled_and_a_linear_buffer_on_the_gpu_with_only_the_rectangles_asked() {
    let edge = Size::new(16, 16);
    let Some((gbm, mut vulkan)) = gpu(edge) else { return };
    let writable = vulkan.scanout_modifiers(Fourcc::Xrgb8888);
    println!("XRGB8888 modifiers written on the GPU: {writable:?}");
    let tiled: Vec<Modifier> = writable
        .iter()
        .copied()
        .filter(|modifier| *modifier != Modifier::Linear)
        .collect();
    assert!(
        !tiled.is_empty(),
        "a GPU with modifier import writes a tiled XRGB8888 layout"
    );
    let mut layouts = vec![tiled];
    if writable.contains(&Modifier::Linear) {
        layouts.push(vec![Modifier::Linear]);
    }
    for modifiers in layouts {
        let Some(gbm_buffer) = buffer(&gbm, edge, &modifiers) else {
            continue;
        };
        let dmabuf = gbm_buffer.export().expect("the buffer as a dmabuf");
        let what = format!("{:?}", dmabuf.format().modifier);
        println!("writing XRGB8888 in {what}");
        let target = vulkan.import_scanout(&dmabuf).expect("the buffer imports for writing");
        assert_eq!(target.size(), edge);

        // A blue frame with a red square, written whole.
        let mut first = frame(Color::from_rgba8(0, 0, 255, 255), edge);
        solid(&mut first, Rect::new(2, 2, 4, 4), Color::from_rgba8(255, 0, 0, 255));
        vulkan.draw(&first, Scale::IDENTITY).expect("the first frame");
        let whole = Rect::new(0, 0, edge.width, edge.height);
        settle(
            vulkan
                .write_scanout(&target, &[whole], Orientation::Normal)
                .expect("the write"),
        );
        let pixels = read(&gbm_buffer, edge);
        assert_eq!(pixels[3 * 16 + 3], RED, "{what}: the red square");
        assert_eq!(pixels[12 * 16 + 12], BLUE, "{what}: the background");

        // A frame that turns two squares green, of which only one is written: the other keeps what the buffer had.
        let mut second = frame(Color::from_rgba8(0, 0, 255, 255), edge);
        solid(&mut second, Rect::new(2, 2, 4, 4), Color::from_rgba8(0, 255, 0, 255));
        solid(&mut second, Rect::new(10, 10, 4, 4), Color::from_rgba8(0, 255, 0, 255));
        vulkan.draw(&second, Scale::IDENTITY).expect("the second frame");
        settle(
            vulkan
                .write_scanout(&target, &[Rect::new(10, 10, 4, 4)], Orientation::Normal)
                .expect("the write"),
        );
        let pixels = read(&gbm_buffer, edge);
        assert_eq!(pixels[11 * 16 + 11], GREEN, "{what}: the rectangle written");
        assert_eq!(
            pixels[3 * 16 + 3],
            RED,
            "{what}: a rectangle not written keeps the buffer's pixels"
        );
        assert_eq!(pixels[0], BLUE, "{what}: and so does the rest");
        assert!(
            vulkan
                .write_scanout(&target, &[], Orientation::Normal)
                .expect("an empty write")
                .is_none(),
            "nothing to write is no fence"
        );
    }
    clean(&vulkan);
}

#[test]
fn a_supersampled_turned_frame_is_written_turned_into_its_buffer_on_the_gpu() {
    // The frame is composed upright at 16x32 (an 8x16 panel turned a quarter, supersampled 2): the buffer is the 16x8
    // panel, whose top-left pixel shows the frame's top-right.
    let composed = Size::new(16, 32);
    let Some((gbm, mut vulkan)) = gpu(composed) else { return };
    let panel = Size::new(16, 8);
    let modifiers = vulkan.scanout_modifiers(Fourcc::Xrgb8888);
    let Some(gbm_buffer) = buffer(&gbm, panel, &modifiers) else {
        return;
    };
    let dmabuf = gbm_buffer.export().expect("the buffer as a dmabuf");
    let target = vulkan.import_scanout(&dmabuf).expect("the buffer imports for writing");
    let mut picture = frame(Color::from_rgba8(0, 0, 255, 255), composed);
    // Red over the frame's top-right quarter (in frame pixels before the 2x average: 8 across, 16 down).
    solid(&mut picture, Rect::new(8, 0, 8, 16), Color::from_rgba8(255, 0, 0, 255));
    vulkan.draw(&picture, Scale::IDENTITY).expect("the frame");
    settle(
        vulkan
            .write_scanout(
                &target,
                &[Rect::new(0, 0, panel.width, panel.height)],
                Orientation::Rotate90,
            )
            .expect("the write"),
    );
    let pixels = read(&gbm_buffer, panel);
    for (x, y) in [(0, 0), (6, 3), (0, 3)] {
        // `panel_to_frame` under a quarter turn: the panel's (x, y) shows the frame's (1 - y, x) as fractions.
        let [fx, fy] = gnoblin_render_frame::geometry::panel_to_frame(
            Orientation::Rotate90,
            [(f64::from(x) + 0.5) / 16.0, (f64::from(y) + 0.5) / 8.0],
        );
        let want = if fx >= 0.5 && fy < 0.5 { RED } else { BLUE };
        assert_eq!(
            pixels[(y * 16 + x) as usize],
            want,
            "the panel's ({x}, {y}) shows the frame's ({fx}, {fy})"
        );
    }
    assert_eq!(
        pixels[7 * 16 + 15],
        BLUE,
        "the panel's bottom-right shows the frame's bottom-left"
    );
    clean(&vulkan);
}

#[test]
fn a_frame_copied_into_a_tiled_buffer_goes_by_blit_and_leaves_its_fence_in_the_buffer() {
    // What a nested session's buffer for its host is (gnoblin-lf3p): GBM's choice among the tiled pairs the renderer
    // copies a frame into. The linear path refuses a tiled buffer, so a copy that succeeds went on the GPU.
    let composed = Size::new(32, 16);
    let Some((gbm, mut vulkan)) = gpu(composed) else { return };
    let tiled: Vec<Modifier> = vulkan
        .frame_copy_formats()
        .iter()
        .filter(|format| format.code == Fourcc::Xrgb8888 && format.modifier != Modifier::Linear)
        .map(|format| format.modifier)
        .collect();
    assert!(
        !tiled.is_empty(),
        "a GPU with modifier import copies a frame into a tiled XRGB8888 buffer"
    );
    let edge = Size::new(16, 16);
    let Some(gbm_buffer) = buffer(&gbm, edge, &tiled) else {
        return;
    };
    let dmabuf = gbm_buffer.export().expect("the buffer as a dmabuf");
    println!("copying into XRGB8888 in {:?}", dmabuf.format().modifier);
    assert_ne!(dmabuf.format().modifier, Modifier::Linear);

    // Blue, with red over the top half of the frame's right half; the buffer is read from the right half.
    let mut picture = frame(Color::from_rgba8(0, 0, 255, 255), composed);
    solid(&mut picture, Rect::new(16, 0, 16, 8), Color::from_rgba8(255, 0, 0, 255));
    vulkan.draw(&picture, Scale::IDENTITY).expect("the frame");
    vulkan
        .copy_frame_region_into_dmabuf(
            &dmabuf,
            Rect::new(0, 0, edge.width, edge.height),
            gnoblin_types::Point::new(16, 0),
            true,
        )
        .expect("a tiled buffer the device writes is copied into on the GPU");
    // The reader waits for the write through the buffer's own fences, as a host compositor does.
    let plane = dmabuf.handles().next().expect("a plane");
    wait_for_writer(plane, Duration::from_secs(10)).expect("the write's fence is in the buffer and signals");
    let pixels = read(&gbm_buffer, edge);
    assert_eq!(pixels[2 * 16 + 2], RED, "buffer (2, 2) is frame (18, 2)");
    assert_eq!(pixels[12 * 16 + 2], BLUE, "buffer (2, 12) is frame (18, 12)");

    // The next frame into the same buffer imports nothing new.
    let next = frame(Color::from_rgba8(0, 255, 0, 255), composed);
    vulkan.draw(&next, Scale::IDENTITY).expect("the next frame");
    vulkan
        .copy_frame_into_dmabuf(&dmabuf, true)
        .expect("the whole frame into the buffer");
    wait_for_writer(plane, Duration::from_secs(10)).expect("the second write signals");
    assert_eq!(
        read(&gbm_buffer, edge)[12 * 16 + 2],
        GREEN,
        "the whole frame from its origin"
    );
    assert_eq!(vulkan.gpu_copies.len(), 1, "a buffer is imported once while it lives");

    // A buffer that is gone is let go of at the next copy.
    drop(dmabuf);
    drop(gbm_buffer);
    let Some(other) = buffer(&gbm, edge, &tiled) else {
        return;
    };
    let other = other.export().expect("the buffer as a dmabuf");
    vulkan
        .copy_frame_into_dmabuf(&other, true)
        .expect("a copy into another buffer");
    assert_eq!(vulkan.gpu_copies.len(), 1, "the dropped buffer's image is released");
    clean(&vulkan);
}

#[test]
fn a_cast_buffer_is_copied_into_on_the_gpu_with_the_cursor_or_without_it() {
    // What a screen cast of an output offers (gnoblin-wayland `allocate_cast_buffers`): linear ARGB8888 GBM buffers
    // allocated for rendering. Each copy goes into a buffer of its own, and one that went on the GPU leaves the buffer's
    // image in `gpu_copies`; the mapped path makes none.
    let size = Size::new(64, 48);
    let Some((gbm, mut vulkan)) = gpu(size) else { return };
    let mut allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING);
    let mut cast_buffer = || {
        let buffer = allocator
            .create_buffer(size.width, size.height, Fourcc::Argb8888, &[Modifier::Linear])
            .expect("a linear ARGB8888 buffer, as a cast allocates");
        let dmabuf = buffer.export().expect("the buffer as a dmabuf");
        (buffer, dmabuf)
    };
    // The cursor's 6 x 6 at (30, 14), white on its diagonal, over orange.
    vulkan
        .draw(&super::decorated(size, 30), Scale::IDENTITY)
        .expect("the frame");
    let at = |pixels: &[[u8; 3]], x: u32, y: u32| pixels[(y * size.width + x) as usize];
    // Every buffer lives to the end: a buffer dropped is let go of at the next copy, which would hide a count.
    let mut kept = Vec::new();
    for (copies, with_cursor) in [(1, true), (2, false)] {
        let (buffer, dmabuf) = cast_buffer();
        vulkan
            .copy_frame_into_dmabuf(&dmabuf, with_cursor)
            .expect("the frame into the cast's buffer");
        assert_eq!(
            vulkan.gpu_copies.len(),
            copies,
            "with_cursor {with_cursor}: the copy went on the GPU, not through a mapping"
        );
        let plane = dmabuf.handles().next().expect("a plane");
        wait_for_writer(plane, Duration::from_secs(10)).expect("the write's fence is in the buffer and signals");
        let pixels = read(&buffer, size);
        if with_cursor {
            assert_eq!(at(&pixels, 30, 14), [255, 255, 255], "the cursor is in the copy");
        } else {
            assert_eq!(at(&pixels, 30, 14), [255, 128, 0], "the cursor is out of the copy");
            assert_eq!(at(&pixels, 35, 19), [255, 128, 0], "all of it");
        }
        assert_eq!(at(&pixels, 36, 14), [255, 128, 0], "beside the cursor is the frame");
        assert_eq!(at(&pixels, 2, 2), [30, 60, 90], "the background is the frame");
        kept.push((buffer, dmabuf));
    }
    // A region read from an origin, as a cast of a window is: the cursor is left out where it falls in the buffer.
    let (buffer, dmabuf) = cast_buffer();
    vulkan
        .copy_frame_region_into_dmabuf(
            &dmabuf,
            Rect::new(0, 0, 20, 20),
            gnoblin_types::Point::new(20, 8),
            false,
        )
        .expect("a region into the cast's buffer");
    assert_eq!(vulkan.gpu_copies.len(), 3, "the region went on the GPU");
    let plane = dmabuf.handles().next().expect("a plane");
    wait_for_writer(plane, Duration::from_secs(10)).expect("the region's write signals");
    let pixels = read(&buffer, size);
    assert_eq!(at(&pixels, 10, 6), [255, 128, 0], "frame (30, 14) without the cursor");
    assert_eq!(at(&pixels, 15, 11), [255, 128, 0], "frame (35, 19) without the cursor");
    clean(&vulkan);
}
