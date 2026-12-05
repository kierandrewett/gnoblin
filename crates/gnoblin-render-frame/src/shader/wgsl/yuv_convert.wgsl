// The conversion of one pixel of a two-plane YUV buffer (NV12, P010) to RGB, shared by the GLES fragment pass
// (`yuv.wgsl`) and the Vulkan compute pass (`yuv_compute.wgsl`).
//
// `red`, `green` and `blue` are the rows of the affine matrix `YuvEncoding::matrix` in `gnoblin-render-frame` makes for
// the buffer's encoding and sample depth: each takes `(y, cb, cr, 1)`, the samples the plane textures read (Cb in the
// chroma texture's red channel, Cr in its green), to one straight channel. The result is opaque, so it is its own
// premultiplied value.

fn gnoblin_yuv_to_rgb(red: vec4<f32>, green: vec4<f32>, blue: vec4<f32>, luma: f32, chroma: vec2<f32>) -> vec4<f32> {
    let samples = vec4<f32>(luma, chroma.x, chroma.y, 1.0);
    let rgb = vec3<f32>(dot(red, samples), dot(green, samples), dot(blue, samples));
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
