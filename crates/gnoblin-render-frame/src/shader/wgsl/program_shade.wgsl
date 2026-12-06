// What a program pass adds after the plugin's source: the body the shared entry point calls.
//
// `draw` is the plugin's function. It gets the point of the program's area this pixel shows (`uv`), the eight numbers
// it was given (`p`) and the program's time in seconds (`t`), and returns a premultiplied colour. The wrapper clamps
// it to a valid premultiplied colour (alpha 0 to 1, each channel no larger than alpha); the picture it writes holds
// nothing else, and only the frame reads it.
fn shade(local: vec2<f32>) -> vec4<f32> {
    let uv = gnoblin_program.area.xy + local * gnoblin_program.area.zw;
    let p = array<f32, 8>(
        gnoblin_program.p[0].x, gnoblin_program.p[0].y, gnoblin_program.p[0].z, gnoblin_program.p[0].w,
        gnoblin_program.p[1].x, gnoblin_program.p[1].y, gnoblin_program.p[1].z, gnoblin_program.p[1].w,
    );
    let drawn = draw(uv, p, gnoblin_program.clock.x);
    let alpha = clamp(drawn.a, 0.0, 1.0);
    return vec4<f32>(clamp(drawn.rgb, vec3<f32>(0.0), vec3<f32>(alpha)), alpha);
}
