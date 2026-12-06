// The vertex stage every pass shares.
//
// It is written in WGSL because the shader language of every renderer is WGSL: the fragment
// stages below are the effects, and this stage is the one quad
// they all draw, so writing it in another language would mean two compilers for one
// pass.
//
// The geometry arrives as attributes rather than uniforms: a draw's rectangle and
// the target's size change per quad, so per-vertex data keeps the fragment stage the
// only stage with a uniform block. One block per program is what makes binding it a
// single `uniform_block_binding(program, 0, 0)` and keeps a program's two stages from
// declaring the same block twice under different names.
//
// `position` is the unit quad corner, `quad` is the destination in physical pixels and
// `viewport` is the target's size.
//
// # The clip-space convention this stage is written in
//
// Pixel y grows downwards (the compositor's convention) and the clip space written here is
// y-down too: `pixel.y = 0` is `clip.y = -1`. That is the convention Vulkan uses, and the
// Vulkan backend will take this module to SPIR-V unchanged. `naga`'s GLSL backend compiles
// the same module for GLES by writing `gl_Position.yz = vec2(-gl_Position.y, ...)` after the
// shader (`WriterFlags::ADJUST_COORDINATE_SPACE`, on by default), which turns it into GL's
// y-up clip space and GL's -1..1 depth range. Writing the GL convention here instead would
// put the fixup the wrong way round on the day the Vulkan backend lands.
//
// A quad of a layer bent by a mesh is drawn one cell at a time (`mesh.rs`): `cell` is the cell's corner and size in the
// quad's unit square, and `top` and `bottom` how far its top-left, top-right, bottom-left and bottom-right corners move,
// in units of the quad. `local` is where the point lies in the quad before it moves, so a texture and a corner clip
// follow the cell; only the vertex is placed where the mesh moves it. A plain quad is one cell, `(0, 0, 1, 1)`, that
// moves nothing.

struct GnoblinVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
}

@vertex
fn gnoblin_entry(
    @location(0) position: vec2<f32>,
    @location(1) quad: vec4<f32>,
    @location(2) viewport: vec2<f32>,
    @location(3) column0: vec4<f32>,
    @location(4) column1: vec4<f32>,
    @location(5) column3: vec4<f32>,
    @location(6) params: vec4<f32>,
    @location(7) cell: vec4<f32>,
    @location(8) top: vec4<f32>,
    @location(9) bottom: vec4<f32>,
) -> GnoblinVertex {
    let at = cell.xy + position * cell.zw;
    let shift = mix(mix(top.xy, top.zw, position.x), mix(bottom.xy, bottom.zw, position.x), position.y);
    let moved = at + shift;
    // A projected quad carries the output's clip matrix applied to the unit point: its clip
    // position is already homogeneous. Depth maps from GL's -w..w range to this stage's 0..w.
    if params.x > 0.5 {
        let clip = column0 * moved.x + column1 * moved.y + column3;
        return GnoblinVertex(vec4<f32>(clip.xy, (clip.z + clip.w) * 0.5, clip.w), at);
    }
    let pixel = quad.xy + moved * quad.zw;
    let clip = vec2<f32>(pixel.x / viewport.x * 2.0 - 1.0, pixel.y / viewport.y * 2.0 - 1.0);
    return GnoblinVertex(vec4<f32>(clip, (params.y + 1.0) * 0.5, 1.0), at);
}
