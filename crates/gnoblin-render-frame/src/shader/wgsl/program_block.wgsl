// What a program pass adds to the shared preamble, in front of the plugin's source.
//
// A program pass draws one offscreen picture of the program's area: the node's rectangle grown by the program's `pad`,
// at the pass's scale. Every coordinate the plugin sees is `uv` over that area, (0, 0) at its top-left and (1, 1) at its
// bottom-right, whatever the scale of the picture it reads or draws, so a pass that reads a quarter-size picture and one
// that reads the backdrop use the same coordinates.
//
// The wrapper owns every binding, as for a user shader (`shader::program::validate` refuses a source that declares one).
// The first input is the shared texture of group 1, mapped from `uv` by the shared block's `src`; the second is group 2,
// mapped by `second_src`. `ProgramBlock::pack` in `uniforms.rs` is the CPU side of this layout: 128 bytes.
struct GnoblinProgram {
    // The eight numbers of the pass, `p[0..8]`.
    p: array<vec4<f32>, 2>,
    // `clock.x` is the program's time in seconds; the other lanes are zero.
    clock: vec4<f32>,
    // One pixel of the first input (xy) and of the second (zw), in `uv` units.
    texel: vec4<f32>,
    // One pixel of the pass's own picture (xy) and one logical pixel (zw), in `uv` units.
    pixel: vec4<f32>,
    // The node's rectangle in `uv`: left, top, right, bottom.
    node: vec4<f32>,
    // The part of the area this draw covers, as origin and size in `uv`: the quad's 0..1 maps onto it.
    area: vec4<f32>,
    // The second input's texture coordinate of a `uv`: origin and scale.
    second_src: vec4<f32>,
}

@group(0) @binding(1) var<uniform> gnoblin_program: GnoblinProgram;
@group(2) @binding(0) var gnoblin_backdrop_tex: texture_2d<f32>;
@group(2) @binding(1) var gnoblin_backdrop_sampler: sampler;

// The premultiplied colour of the first input at `uv`. A point outside the area reads the nearest edge pixel; the level
// is fixed at 0, so it can be called from any control flow.
fn first(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(gnoblin_tex, gnoblin_sampler, gnoblin.src.xy + uv * gnoblin.src.zw, 0.0);
}

// The premultiplied colour of the second input at `uv`, read as `first` is.
fn second(uv: vec2<f32>) -> vec4<f32> {
    let at = gnoblin_program.second_src.xy + uv * gnoblin_program.second_src.zw;
    return textureSampleLevel(gnoblin_backdrop_tex, gnoblin_backdrop_sampler, at, 0.0);
}

// One pixel of the first input, in `uv` units.
fn first_texel() -> vec2<f32> {
    return gnoblin_program.texel.xy;
}

// One pixel of the second input, in `uv` units.
fn second_texel() -> vec2<f32> {
    return gnoblin_program.texel.zw;
}

// One pixel of the picture this pass draws, in `uv` units.
fn target_texel() -> vec2<f32> {
    return gnoblin_program.pixel.xy;
}

// One logical pixel, in `uv` units: a radius the plugin states in logical pixels times this is a distance in `uv`.
fn logical_pixel() -> vec2<f32> {
    return gnoblin_program.pixel.zw;
}

// The node's rectangle in `uv`: left, top, right, bottom.
fn node_rect() -> vec4<f32> {
    return gnoblin_program.node;
}
