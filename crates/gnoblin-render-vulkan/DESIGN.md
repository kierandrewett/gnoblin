# The Vulkan renderer: design

Vulkan is the minimum bar: every window effect draws on Vulkan, and GLES is held to the same pictures. `src/lib.rs`
lists what the renderer draws and its failure modes; this file records the decisions behind it and the reasons.

## Shape

```text
VulkanDevice (one per physical GPU, Rc)
  VkContext          instance, device, queue, extensions, limits, DRM node
  Allocator          sub-allocated device memory; dmabuf memory is always dedicated
  Pipelines          shipped passes, user-shader cache, on-disk pipeline cache
  TextureCache       client textures by content key, shared by all outputs
  Timeline           one timeline semaphore; every submit signals the next value
  RetireQueue        objects released when the timeline passes their value

Vulkan (one per output)
  target             persistent RGBA8 image the frame is composed in
  two frame slots    command buffer, descriptor arena, uniform ring per frame in flight
  saved pixels       under the cursor and overlay, for captures that leave them out
```

One device per GPU, shared by every output on it, so a window that spans two outputs is uploaded once and a lost device
is rebuilt once. A backend's outputs share the device through one `GpuShare`: the first output makes it, the others draw
on it (`Vulkan::with_device`). `Vulkan::new` makes a private device, for tests.

## Presentation

### Nested on a Wayland host

The nested presenter copies the finished frame into a GBM buffer allocated on the host's main device and attaches it, or
reads the frame back into `wl_shm` when that fails. Vulkan fills the GBM buffer with `vkCmdBlitImage` from its target.
There is no `VK_KHR_wayland_surface` swapchain:

- A WSI swapchain takes buffer attachment, release and pacing away from the nested loop, which drives both paths from
  the host's frame callbacks.
- The dmabuf route is the same mechanism as DRM scan-out and dmabuf capture: one import path, tested once, serves three
  uses, and the presenter stays renderer-neutral.

The presenter allocates from `AnyRenderer::frame_copy_formats` intersected with the host's pairs. For Vulkan that is the
pairs the device can write as a blit destination, then the linear ones. Narrowing to the pairs the device can only
sample lets GBM pick a modifier the blit refuses, and the output then falls back to shared memory for the whole session
at several times the CPU cost. A slot is written again only after the host released its `wl_buffer` and the buffer polls
writable (`wait_for_readers`), because a host hands a buffer back once its reads are queued, not finished.

A capture into a client's dmabuf, a screen cast's buffer included, takes the same blit when the device writes the
buffer and the output is SDR; otherwise it is the linear CPU copy. A capture that leaves the cursor out adds three
commands to the same submission: the pixels the frame saved before drawing the cursor are copied into an image of the
target's format, which is kept and grown with the cursor, and that image is blitted over the cursor's rectangle in the
buffer. Before this, such a capture read the frame back and wrote it through the mapping: a 2560x1440 cast of a
session with a cursor spent 9 to 15 ms of each frame there.

### DRM scan-out

`gnoblin-backend-drm` keeps its own GBM ring and flip state machine (not Smithay's `DrmCompositor`) for every renderer.
Vulkan imports each GBM buffer once as an explicit-modifier image and writes it with a blit of the slot's missed
rectangles. The blit converts the target's `R8G8B8A8` to the buffer's `B8G8R8A8`, and the buffer image needs no view or
render pass. The image is acquired from `VK_QUEUE_FAMILY_FOREIGN_EXT` in `GENERAL`, which keeps what the buffer held
outside those rectangles. Each slot accumulates the damage of the frames it missed (`SlotDamage`); the same rectangles
go to `FB_DAMAGE_CLIPS`. Nothing is read back, so a capture on DRM reads the target before the scan-out copy.

### Handing a finished frame on

| Consumer                     | First choice                                   | Fallback                                  |
| ---------------------------- | ---------------------------------------------- | ----------------------------------------- |
| KMS plane with `IN_FENCE_FD` | the blit's exported `sync_file` as the fence   | none needed                               |
| KMS without `IN_FENCE_FD`    | wait for the `sync_file` before the flip       | the only CPU wait on the present path     |
| Host compositor (nested)     | `DMA_BUF_IOCTL_IMPORT_SYNC_FILE` on the dmabuf | CPU wait before `attach`                  |
| Capture client (dmabuf)      | `DMA_BUF_IOCTL_IMPORT_SYNC_FILE` on its dmabuf | CPU wait before the frame's `ready` event |

Whether a plane takes a fence is decided once per connector (`plane_takes_fence` in `gnoblin-backend-drm/src/gpu.rs`),
with Smithay's rule: atomic, syncobj-capable, the plane has the property, and not NVIDIA before 560.35.03, where such
commits fail.

## Client buffers

### Shared memory with damage

`Surface::content` carries a `ContentKey`: a process-unique surface id, a commit counter that rises on every commit that
changes pixels, and that commit's buffer damage (`None` when unknown, which differs from empty). The texture cache is
keyed by surface, as wlroots does, because surface damage is relative to the surface's previous content, not to the
buffer's.

- Same commit as cached: no upload.
- Next commit, same size: upload only the damage rectangles.
- A gap in commits, a new size, unknown damage or no key: upload the whole buffer.
- A surface not drawn for 120 frames, or destroyed, gives its texture back through the retire queue.

A closing window's snapshot gets a surface id of its own and one commit. `xrgb8888` uses an image view swizzle `A = ONE`
instead of a separate pipeline.

### dmabuf import

A pair is offered when the driver lists the modifier with sampled, linearly filtered features and the image format query
with the dmabuf handle type answers importable. `DRM_FORMAT_MOD_INVALID` is never offered: Vulkan cannot import an
implicit modifier. The feedback's main device is the render node from `VK_EXT_physical_device_drm`, or from the PCI
address (`VK_EXT_pci_bus_info`) when a layer hides that extension. There is one tranche, because client buffers are
never scanned out directly.

Before any plane is mapped or handed to a driver, `gnoblin_render_frame::dmabuf::unmappable` checks that every plane is
a real dma-buf holding the bytes it claims: a regular file or pipe passes the protocol's own size check, and one the
client shrinks would fault the compositor with SIGBUS. A refused import fails the buffer before the client may use it,
never a black window. Each use acquires the image from the foreign queue family and releases it after the frame.

A device without `VK_EXT_image_drm_format_modifier` (lavapipe) offers LINEAR only. It imports the fd as a `VkBuffer` and
copies it into a cached texture, and writes a LINEAR target the same way in reverse. This keeps lavapipe testable
without pretending it can sample a tiled buffer.

### YUV

`NV12` and `P010` are offered in every modifier whose two plane formats the device imports single-plane. Each plane is
its own image, and a compute pass converts the buffer into the surface's RGBA texture once per commit, with the matrix
and range of `wp_color_representation_v1` (BT.601 narrow when unset), shared with GLES (`gnoblin_render_frame::yuv`).
`VkSamplerYcbcrConversion` was rejected: it fixes the matrix in an immutable sampler (one pipeline per encoding), and
its support per format and modifier is optional. YUV is never converted on the CPU: a device that cannot import the
planes does not offer the format.

### Synchronisation with clients

Implicit sync is the default and must work, because most clients use it. Before sampling a client dmabuf, its write
fence is exported with `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`, imported as a temporary semaphore and waited on in the frame's
submit.

Explicit sync is `linux-drm-syncobj-v1` through Smithay's `drm_syncobj` (`gnoblin-backend/src/explicit_sync.rs`). It is
served only where the promise can be kept: a renderer that reports retirement (Vulkan through its timeline, GLES through
a fence after each frame) on a render node whose kernel supports syncobj eventfds. CPU drivers name no node and do not
serve it. Acquire points block the commit on an eventfd, so the renderer never waits on one. The release point is taken
out of the surface when the commit applies (Smithay would signal it when the next commit replaces the buffer, which is
too early) and signalled once the surface shows newer content and the timeline has retired every frame submitted up to
then.

## Effects

Every effect is written once in the shared WGSL (`gnoblin-render-frame/src/shader/wgsl/`) and compiled by `naga` to
SPIR-V for Vulkan and GLSL ES for GLES. Colour-only operations also exist as one Rust function
(`gnoblin_render_frame::grade`), so a solid colour is graded exactly on the CPU and the software renderer has a
reference. When the renderers disagree, this section decides, not whichever golden is newer.

### Paint order of one layer

The order is fixed by kind. Within one kind, list order is paint order, later on top. That differs from CSS
`box-shadow`, where the first shadow is on top; the goldens depend on the current rule, so it stays.

1. Outer shadows.
2. A program's glass (its last pass), clipped to the layer's rounded shape.
3. Background.
4. Inset shadows.
5. Content: the client buffer, the solid colour, or the shader passes that replace it; then the filter grade.
6. Borders.
7. The layer's tint, opacity and corner clip over steps 3 to 6. An outer shadow carries the opacity but not the tint, so
   a faded window fades its shadow, as in CSS.

### What each effect means

| Effect        | Shape it follows                  | Meaning                                                                                    |
| ------------- | --------------------------------- | ------------------------------------------------------------------------------------------ |
| Outer shadow  | silhouette or the layer           | full strength at the edge, fading outwards over `blur`; `spread` grows the shape           |
| Inset shadow  | inside the layer's rounded shape  | the outer falloff mirrored: full at the edge, fading inwards over `blur`                   |
| Border        | silhouette                        | a band of signed distance, inside or outside                                               |
| Program glass | the layer's rounded shape         | the program's last pass, drawn from what is below and the passes before it                 |
| Background    | the layer's rounded shape         | one colour under the content                                                               |
| Filter grade  | the layer's own pixels            | saturate, brightness, contrast of everything the layer paints                              |
| Filter blur   | the layer's own pixels and margin | the blur program (`gnoblin_blur`) over everything the layer paints, spilling past its edge |

The corner radius applies to every shape. Neither shadow is a CSS Gaussian (CSS reaches half strength at the edge);
changing that would redraw every golden and every plugin's look, so the existing falloff stays and the inset one mirrors
it. As in CSS, an inset shadow paints below the content, so an opaque client hides it.

Grades run on straight sRGB values, clamped after each step, in a fixed order: saturate (CSS `feColorMatrix`),
brightness, contrast. No transfer function is applied, as browsers grade CSS filters. A node of several layers passes
its grade down to each layer as it passes opacity, with the same limit where translucent children overlap.

Grain is a PCG hash of the pixel's physical position relative to the layer's top-left, so it moves with the window and
is the same on every renderer and every frame.

A filter blur draws the layer's pieces into a picture grown by the blur's reach, then blurs it with the program every
blur in Gnoblin draws (`gnoblin_blur`, reading the picture as its `content`). The blurred picture is composed unclipped,
so it spills past the edge as in CSS. A program's glass on the same layer stays outside that picture.

A renderer that does not draw a kind names it in the node's `skipped` list as `unsupported-by-renderer`. One corner
radius per node: four radii need a node schema change first.

## Views

A View's source subtree is drawn into a colour and depth-stencil image of its own, redrawn only when its revision, size
or liveness changes. The pictures belong to the device, so two outputs showing one View share one picture. The stencil
nests clipping ancestors; inside a View, layers are drawn in painter's order as GLES draws them, and the depth buffer
serves layers placed in three dimensions on an output. An image is retired with the timeline value of the last frame
that sampled it. A capture reads the scene's capture variant, so a secure node never reaches it.

## Robustness

### Device selection

A backend that names a DRM node (the nested host's dmabuf `main_device`) gets the device on that node
(`DeviceChoice::RenderNode`), so the buffers it shares with the host are on the host's GPU; without one there, it gets
the best device and the presenter may fall back to `wl_shm`. Otherwise the best device by type wins: discrete,
integrated, virtual, then CPU. A machine with none is `VulkanError::NoDevice` with every device's reason.

Vulkan 1.2 is the floor, for timeline semaphores in core.

### Memory and pipelines

- Device-local images and buffers are sub-allocated (`gpu-allocator`), so a steady session makes no `vkAllocateMemory`
  call. Imported and exported dmabuf memory is always a dedicated allocation.
- Host-visible staging and readback buffers are trimmed after each frame to what one steady frame needs.
- The driver's pipeline cache persists in `$XDG_CACHE_HOME/gnoblin/vulkan/`; a file that fails a check is deleted and
  ignored, never trusted. A blob that fails the same check (a driver that returns less than the header it wrote) is not
  written, so a run never deletes the file the run before wrote.
- A plugin's shader pipelines are kept by source in a 64-entry cache, so a reload that writes the same source does not
  recompile.
- A cached texture owns a long-lived descriptor set, so a steady frame writes no texture descriptors.

### Frame pacing

Each output has two frame slots. `draw` records, submits with the next timeline value and returns; a slot is waited for
before reuse, which in steady state has long passed. A capture waits only for the frame it reads. The retire queue
destroys what a frame used once the timeline passes it, instead of `wait_idle`. Present timing stays the backend's.

### A lost device

`VK_ERROR_DEVICE_LOST` makes every output on the device return `RenderError::Lost`. Whoever owns the renderer rebuilds
it (the headless and nested targets, the DRM `Buffers`) with one pacing,
`gnoblin_backend::render::recovery::RebuildPacing`: 0 ms, 100 ms, 1 s, then every 5 s. The first output to rebuild makes
the new device and the others share it; every output is damaged whole. GBM buffers survive and are imported again, so
the last frame stays on screen during recovery instead of black.

## Choosing the renderer

`compositor.renderer = auto` (`RendererKind` in `gnoblin-backend/src/render/renderer.rs`) is software on headless, GLES
on DRM, and GLES, then Vulkan, then software on nested. An explicit choice is never second-guessed. Lavapipe is not fit
for a long session: the driver grows the process by about 0.8 MiB a frame (`crates/gnoblin-wayland/DESIGN.md`, "Vulkan
on lavapipe").
