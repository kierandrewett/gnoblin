//! Example 19: a custom shader in Rust.
//!
//! A [`ShaderFilter`] on the style of every window tints each of them: `effect` gets the window's colour and moves it a quarter of
//! the way towards a warm orange (`p[0]` to `p[2]` are the colour and `p[3]` how far to go). The library writes it to each window's node
//! as one `shader` effect.
//!
//! A shader is drawn unless the compositor's `compositor.user-shaders` setting is switched off, and only by a renderer that draws shaders. While
//! it is off the windows are drawn as they are, and `<Super>w` logs why: the style warnings of the windows, which name the
//! setting. The compositor checks the source before it accepts it: a source it refuses leaves the window's other effects as they were,
//! and the compositor's log says where the source is wrong.
//!
//! Build it with `cargo build -p gnoblin-example-shader-tint` and turn it on with a `shader-tint` block in `config.kdl`;
//! `examples/README.md` shows how. See `docs/guides/shaders-and-programs.md`.

use gnoblin::stdlib::prelude::*;

/// The tint: `p[0]` to `p[2]` is the colour, `p[3]` the strength from 0 to 1. The window's colour is premultiplied, so the tint is
/// scaled by its alpha and a transparent corner stays transparent.
const TINT: &str = "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n\
    let tint = vec3<f32>(p[0], p[1], p[2]) * c.a;\n\
    return vec4<f32>(mix(c.rgb, tint, p[3]), c.a);\n\
}\n";

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let tint = ShaderFilter {
        params: vec![1.0, 0.55, 0.2, 0.25],
        ..ShaderFilter::new(TINT.to_owned())
    };
    ClientStyle::of_clients(&objects)?.set_filter(&[tint.into()])?;

    g.bind("<Super>w", |g| {
        let said = (|| -> gnoblin::Result<Vec<String>> {
            let mut warnings = Vec::new();
            for client in g.clients()?.to_list()? {
                warnings.extend(client.style_warnings()?);
            }
            Ok(warnings)
        })();
        match said {
            Ok(warnings) if warnings.is_empty() => g.log("shader tint: no window has style warnings"),
            Ok(warnings) => {
                for warning in warnings {
                    g.log(&format!("shader tint: {warning}"));
                }
            }
            Err(error) => g.log(&format!("shader tint: cannot read the style warnings: {error}")),
        }
    })?;

    g.log("shader tint plugin is running");
    Ok(())
}
