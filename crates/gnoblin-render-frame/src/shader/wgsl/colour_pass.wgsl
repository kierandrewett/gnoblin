// The pass that draws a surface's picture into its output's working space, once per commit, and the pass that encodes an
// HDR output's working space into its HDR10 signal at scan-out. Both draw a whole texture into a target of its size.
//
// The quad covers the whole target and `local` runs from (0, 0) at the top to (1, 1) across it. `GnoblinColourFlip.flip.x`
// is 1 when the pass reads row `h - 1 - r` for the target's row `r` (a GL framebuffer's first memory row is its bottom, so
// a picture made for the surface pass keeps the source's memory order, as `yuv.wgsl` does) and 0 when it reads row `r`.
// The source is premultiplied and so is the result.

struct GnoblinColourFlip {
    flip: vec4<f32>,
}

struct GnoblinColourOut {
    @location(0) colour: vec4<f32>,
}

@group(0) @binding(0) var<uniform> gnoblin_colour: GnoblinColour;
@group(0) @binding(1) var<uniform> gnoblin_colour_flip: GnoblinColourFlip;
@group(1) @binding(0) var gnoblin_colour_source: texture_2d<f32>;
@group(1) @binding(1) var gnoblin_colour_sampler: sampler;

@fragment
fn gnoblin_entry(@location(0) local: vec2<f32>) -> GnoblinColourOut {
    let at = vec2<f32>(local.x, select(local.y, 1.0 - local.y, gnoblin_colour_flip.flip.x > 0.5));
    let sample = textureSampleLevel(gnoblin_colour_source, gnoblin_colour_sampler, at, 0.0);
    return GnoblinColourOut(gnoblin_colour_convert_premultiplied(gnoblin_colour, sample));
}
