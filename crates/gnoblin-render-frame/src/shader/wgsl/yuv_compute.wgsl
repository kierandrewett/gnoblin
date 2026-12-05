// The Vulkan pass that turns a client's imported GPU buffer into the RGBA texture the layer passes sample, once per
// commit: a two-plane YUV buffer converted, or a packed RGB buffer in any tiling copied.
//
// One invocation writes one texel of `gnoblin_out`, which has the buffer's size. A buffer the client marked
// `y_inverted` is read bottom row first, so the texture is the right way up as every other texture is.
//
// Layout of `GnoblinImport` (five `vec4`, 80 bytes): the matrix rows `red`, `green`, `blue` (`YuvEncoding::matrix`);
// `shape` = width, height, then how far a chroma texture coordinate moves per luma one across and down
// (`YuvPlanes::chroma_scale`); `mode.x` is 1 for a YUV buffer and 0 for a packed one, `mode.y` is 1 for a buffer read
// bottom row first.

struct GnoblinImport {
    red: vec4<f32>,
    green: vec4<f32>,
    blue: vec4<f32>,
    shape: vec4<f32>,
    mode: vec4<f32>,
}

@group(0) @binding(0) var<uniform> gnoblin_import: GnoblinImport;
@group(0) @binding(1) var gnoblin_luma: texture_2d<f32>;
@group(0) @binding(2) var gnoblin_chroma: texture_2d<f32>;
@group(0) @binding(3) var gnoblin_sampler: sampler;
@group(0) @binding(4) var gnoblin_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn gnoblin_entry(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(gnoblin_import.shape.xy);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    var row = id.y;
    if gnoblin_import.mode.y > 0.5 {
        row = size.y - 1u - id.y;
    }
    let at = vec2<u32>(id.x, row);
    if gnoblin_import.mode.x < 0.5 {
        textureStore(gnoblin_out, vec2<i32>(id.xy), textureLoad(gnoblin_luma, vec2<i32>(at), 0));
        return;
    }
    let local = (vec2<f32>(at) + vec2<f32>(0.5)) / vec2<f32>(size);
    let luma = textureSampleLevel(gnoblin_luma, gnoblin_sampler, local, 0.0).r;
    let chroma = textureSampleLevel(gnoblin_chroma, gnoblin_sampler, local * gnoblin_import.shape.zw, 0.0).rg;
    let rgb = gnoblin_yuv_to_rgb(gnoblin_import.red, gnoblin_import.green, gnoblin_import.blue, luma, chroma);
    textureStore(gnoblin_out, vec2<i32>(id.xy), rgb);
}
