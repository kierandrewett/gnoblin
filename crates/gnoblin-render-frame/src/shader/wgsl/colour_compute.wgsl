// The Vulkan pass that converts a picture from one colour description into another (`ColourTransform`), as a compute
// shader: a surface's texture into its output's working space once per commit, written into the storage image the layer
// passes then sample, and an HDR output's working space into its HDR10 signal for scan-out.
//
// One invocation writes one texel, the texel of the same place in the source, so the picture keeps the source's size and
// orientation. `region` is the rectangle of texels this dispatch covers: x and y of its first texel, then its width and
// height (the whole picture, or one damaged rectangle of the signal). The source is premultiplied and so is the result.
//
// The storage format below is the one of an SDR working space; `sources::colour_compute` names the output's own.

struct GnoblinColourCompute {
    colour: GnoblinColour,
    region: vec4<f32>,
}

// Push constants (naga's `immediate` address space).
var<immediate> gnoblin_colour_push: GnoblinColourCompute;
@group(0) @binding(0) var gnoblin_colour_source: texture_2d<f32>;
@group(0) @binding(1) var gnoblin_colour_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn gnoblin_entry(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(gnoblin_colour_push.region.zw);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let at = vec2<i32>(vec2<u32>(gnoblin_colour_push.region.xy) + id.xy);
    let sample = textureLoad(gnoblin_colour_source, at, 0);
    textureStore(gnoblin_colour_out, at, gnoblin_colour_convert_premultiplied(gnoblin_colour_push.colour, sample));
}
