// The GLES pass that draws a two-plane YUV buffer into an RGBA texture of its size, once per commit.
//
// The quad covers the whole target and `local` runs from (0, 0) at the top to (1, 1) across it, top as the compositor
// counts. A GL framebuffer's first memory row is its bottom, so the pass reads luma row `h - 1 - r` for the target's
// on-screen row `r`: the RGBA texture's first memory row is then the buffer's first row, as a direct import would have
// it, and the layer is mapped exactly as an RGB buffer is (found on radeonsi and llvmpipe: drawn the other way, an
// upright NV12 buffer showed upside down).
//
// Layout: `GnoblinYuv` (block 0) is the matrix, three `vec4`; `GnoblinYuvPlanes` (block 1) holds in `chroma.xy` how far
// a chroma texture coordinate moves per luma one (`YuvPlanes::chroma_scale`). The luma plane is on the layer's texture
// unit and the chroma plane on the backdrop's.

struct GnoblinYuv {
    red: vec4<f32>,
    green: vec4<f32>,
    blue: vec4<f32>,
}

struct GnoblinYuvPlanes {
    chroma: vec4<f32>,
}

struct GnoblinYuvOut {
    @location(0) colour: vec4<f32>,
}

@group(0) @binding(0) var<uniform> gnoblin_yuv: GnoblinYuv;
@group(0) @binding(1) var<uniform> gnoblin_yuv_planes: GnoblinYuvPlanes;
@group(1) @binding(0) var gnoblin_luma: texture_2d<f32>;
@group(1) @binding(1) var gnoblin_luma_sampler: sampler;
@group(2) @binding(0) var gnoblin_chroma: texture_2d<f32>;
@group(2) @binding(1) var gnoblin_chroma_sampler: sampler;

@fragment
fn gnoblin_entry(@location(0) local: vec2<f32>) -> GnoblinYuvOut {
    let at = vec2<f32>(local.x, 1.0 - local.y);
    let luma = textureSampleLevel(gnoblin_luma, gnoblin_luma_sampler, at, 0.0).r;
    let chroma = textureSampleLevel(gnoblin_chroma, gnoblin_chroma_sampler, at * gnoblin_yuv_planes.chroma.xy, 0.0).rg;
    return GnoblinYuvOut(gnoblin_yuv_to_rgb(gnoblin_yuv.red, gnoblin_yuv.green, gnoblin_yuv.blue, luma, chroma));
}
