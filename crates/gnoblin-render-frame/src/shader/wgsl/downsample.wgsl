// The whole-output pass of a DRM scan-out and of a supersampled output: the composed frame, averaged down to the mode
// the display shows and turned as the panel shows it.
//
// An output composed at `mode * s` is shown at `mode`. This pass reads the finished virtual surface and writes the
// real-size target, so the display shows each pixel as the average of what covers it. An output turned by its
// transform (`wl_output.transform`) is composed upright at the turned size, and this pass also draws it into the
// panel's buffer the way the panel shows it, so no CPU ever turns a frame. It is a separate pass with its own uniform
// block, like the view pass: the layer passes never see its fields.
//
// Each target pixel is mapped into the upright frame by `map` (a `TextureMap`: `gnoblin_render_frame::geometry::
// TextureMap::scanout`, the same mapping a layer's quad samples its texture with, with the quad's axes exchanged when
// `taps.w` is 1). The point it lands on is a fraction of the frame.
//
// When the virtual size is a whole multiple of the turned target on both axes (a factor of 1, 2 or 4) every target
// pixel is the exact mean of the `across x down` block of the frame it covers, read with `textureLoad` so the filter
// state of the texture cannot blend a neighbour in. When it is not (a factor of 1.5), the pass takes one bilinear
// sample at the point the target pixel's centre lands on, which is the same rule `Image::downsample` follows on the
// CPU. `Image::box_ratio` in `gnoblin-render-frame` decides which of the two applies, and the renderer writes the
// result into `taps`.
//
// A half is rounded up as the CPU path rounds it: the mean is raised by a thousandth of a level, far below the gap
// between two means that are not a tie, so only an exact half moves, and it moves up. The draw replaces the target.
//
// Textures are bottom-up in GL, so a top-down pixel row `y` of an `h` row surface is texel row `h - 1 - y`. A Vulkan
// image is top-down already: `taps.z` is 1 for such a source and the rows are read as they are. It is 0 for GL's
// bottom-up one. `map` is always stated top-down.
//
// Layout (three `vec4`, 48 bytes in WGSL and std140 alike):
//   sizes: target width, target height, source width, source height
//   taps:  source pixels per (turned) target pixel across and down, both zero when the pass samples bilinearly; 1 when
//          the source is top-down (Vulkan), 0 when it is bottom-up (GL); 1 when the target's axes run along the
//          frame's other axes (a quarter turn)
//   map:   origin x, origin y, scale x, scale y of the frame the target maps onto, in fractions of the frame
// `DownsampleUniforms` in `gnoblin-render-gles` and `DownsampleBlock` in `gnoblin-render-vulkan` pack exactly this.

struct GnoblinDownsample {
    sizes: vec4<f32>,
    taps: vec4<f32>,
    map: vec4<f32>,
}

struct GnoblinDownsampleOut {
    @location(0) colour: vec4<f32>,
}

@group(0) @binding(0) var<uniform> gnoblin_downsample: GnoblinDownsample;
@group(1) @binding(0) var gnoblin_tex: texture_2d<f32>;
@group(1) @binding(1) var gnoblin_sampler: sampler;

@fragment
fn gnoblin_entry(@location(0) local: vec2<f32>) -> GnoblinDownsampleOut {
    // The quad covers the whole target, so the unit point scaled by the size is the pixel.
    let target_size = gnoblin_downsample.sizes.xy;
    let source_size = gnoblin_downsample.sizes.zw;
    let at = floor(local * target_size);
    let centre = (at + vec2<f32>(0.5)) / target_size;
    let along = select(centre, centre.yx, gnoblin_downsample.taps.w > 0.5);
    // The fraction of the upright frame this pixel's centre shows.
    let shown = gnoblin_downsample.map.xy + along * gnoblin_downsample.map.zw;
    let top_down = gnoblin_downsample.taps.z > 0.5;
    if gnoblin_downsample.taps.x > 0.5 {
        let across = i32(gnoblin_downsample.taps.x);
        let down = i32(gnoblin_downsample.taps.y);
        // The centre lands in the middle of one block of the frame: its index is that cell of the turned target.
        let cell = floor(shown * source_size / vec2<f32>(f32(across), f32(down)));
        let origin = vec2<i32>(cell) * vec2<i32>(across, down);
        let last_row = i32(source_size.y) - 1;
        var sum = vec4<f32>(0.0);
        for (var row = 0; row < down; row = row + 1) {
            for (var column = 0; column < across; column = column + 1) {
                let y = origin.y + row;
                sum = sum + textureLoad(gnoblin_tex, vec2<i32>(origin.x + column, select(last_row - y, y, top_down)), 0);
            }
        }
        let mean = sum / f32(across * down) + vec4<f32>(0.001 / 255.0);
        return GnoblinDownsampleOut(min(mean, vec4<f32>(1.0)));
    }
    let uv = vec2<f32>(shown.x, select(1.0 - shown.y, shown.y, top_down));
    // An explicit level needs no uniform control flow, which the branch above is not guaranteed to give the driver.
    return GnoblinDownsampleOut(textureSampleLevel(gnoblin_tex, gnoblin_sampler, uv, 0.0));
}
