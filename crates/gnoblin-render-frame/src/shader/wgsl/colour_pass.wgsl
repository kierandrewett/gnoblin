// The GLES pass that draws a surface's picture into its output's working space, once per commit, and the pass that
// encodes an HDR output's working space into its HDR10 signal. Both draw a whole texture into a target of its size.
//
// The quad covers the whole target and `local` runs from (0, 0) at the top to (1, 1) across it, top as the compositor
// counts. A GL framebuffer's first memory row is its bottom, so the pass reads source row `h - 1 - r` for the target's
// on-screen row `r`: the result keeps the source's memory order, as `yuv.wgsl` does. A surface's picture is then mapped
// exactly as its buffer is, and the signal holds each pixel where the target holds it (found on radeonsi and llvmpipe:
// read the other way, the signal was the target upside down).
// The source is premultiplied and so is the result.

struct GnoblinColourOut {
    @location(0) colour: vec4<f32>,
}

@group(0) @binding(0) var<uniform> gnoblin_colour: GnoblinColour;
@group(1) @binding(0) var gnoblin_colour_source: texture_2d<f32>;
@group(1) @binding(1) var gnoblin_colour_sampler: sampler;

@fragment
fn gnoblin_entry(@location(0) local: vec2<f32>) -> GnoblinColourOut {
    let at = vec2<f32>(local.x, 1.0 - local.y);
    let sample = textureSampleLevel(gnoblin_colour_source, gnoblin_colour_sampler, at, 0.0);
    return GnoblinColourOut(gnoblin_colour_convert_premultiplied(gnoblin_colour, sample));
}
