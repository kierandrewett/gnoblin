# Shaders and programs

Draw your own pixels on a window with a WGSL shader, or draw a multi-pass effect behind it with a program. Plugin code
only: each Rust example below is a whole `src/lib.rs` of a plugin, and [Write a plugin](/write-a-plugin) shows how to
build it and load it into your session.

## Write your own shader

A shader is a small GPU program that decides the colour of each pixel of a window. A `ShaderFilter` in a style's `filter`
or `backdrop_filter` list gives a window one. The shaders of `backdrop_filter` come first, then those of `filter`.

```rust
use gnoblin::stdlib::{ClientStyle, Filter, ShaderFilter};
use gnoblin::stdlib::prelude::*;

const TINT: &str = r#"
fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let tint = vec3<f32>(p[0], p[1], p[2]) * c.a;
    return vec4<f32>(mix(c.rgb, tint, p[3]), c.a);
}
"#;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let mut tint = ShaderFilter::new(TINT.to_string());
    tint.params = vec![1.0, 0.55, 0.2, 0.25];
    ClientStyle::of_clients(&objects)?.set_filter(&[Filter::Shader(tint)])?;
    Ok(())
}
```

With these numbers the shader moves every pixel a quarter of the way towards orange: white becomes `(1, 0.8875, 0.8)` and
black `(0.25, 0.1375, 0.05)`. The window's shape, corners, shadow and border do not change. The same shader is in
`examples/19-shader-tint/` of the source tree.

![Two terminals whose dark backgrounds are brown, tinted a quarter of the way to orange, over a pale gradient](../images/gnoblin-shader-tint.png)

The source is WGSL. It defines one function and may add constants, structs and helper functions:

```wgsl
fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32>
```

| Name   | Meaning                                                                                                  |
| ------ | -------------------------------------------------------------------------------------------------------- |
| `c`    | The window's own colour at this pixel, premultiplied by its alpha.                                       |
| `uv`   | Where this pixel is over the window's rectangle: `(0, 0)` is the top left and `(1, 1)` the bottom right. |
| `p`    | The numbers you gave in `params`, `p[0]` to `p[7]`. Numbers you did not give are 0.                      |
| `t`    | Time in seconds.                                                                                         |
| result | The colour to draw, premultiplied.                                                                       |

The compositor clamps the result, applies the window's opacity and cuts it to the rounded corners, so the shader need not.
The numbers do not change on their own: animate a shader through `t`, or by writing new `params`.

### Read what is behind the window

The shader may call `backdrop(uv)`, which returns the premultiplied colour of what is behind the window at `uv`. A `uv`
outside 0 to 1 reads the nearest edge pixel. This one draws the window over a sideways smear of the backdrop. To try it,
put it in place of `TINT` in the first example and set `tint.params = vec![0.01];`:

```wgsl
fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 7; i++) {
        sum = sum + backdrop(uv + vec2<f32>((f32(i) - 3.0) * p[0], 0.0));
    }
    let behind = sum / 7.0;
    return c + behind * (1.0 - c.a);
}
```

`c + behind * (1.0 - c.a)` is the usual "over": a pixel the window covers fully keeps its colour, and a clear pixel shows
the smear. A translucent terminal over a photo shows the photo, softened sideways.

The backdrop is what a screen capture shows and nothing more:

- Secure windows, the lock screen and authentication prompts read as opaque black.
- The cursor is not in it.
- It holds the windows below the shader's own window. A window never reads itself or the windows above it.

### Limits

The compositor checks every source when you write it, so a bad shader is refused the same way on every renderer. It keeps
its answer for a source, so writing the same source again, for the next window say, costs no new check.

| Limit                                    | Value                                                                                                                                                   |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Source size                              | 16 KiB                                                                                                                                                  |
| Numbers in `params`                      | 8, each finite                                                                                                                                          |
| Shaders on one window                    | 4. The library draws the first four and says so in the style warnings.                                                                                  |
| Loops                                    | Only `for (var i = 0; i < 8; i++)`: a constant start, a constant bound with `<` or `<=`, a constant positive step, and a counter the body never writes. |
| Trips of one loop, of nested loops       | 64, and 256 multiplied                                                                                                                                  |
| Texture reads, `backdrop` calls included | 16 in the worst case: a `for` body counts once for each trip, and an `if` counts its larger arm.                                                        |
| Expressions in your functions            | 2048                                                                                                                                                    |
| Recursion                                | None                                                                                                                                                    |

The source may not declare a module-level `var`, an `override`, a texture, a sampler, a buffer or an entry point. No function may
take a pointer.

The names `shade`, `backdrop` and `GnoblinEffectOut`, and any name that starts with `gnoblin`, belong to the compositor.

### When a shader is not drawn

A window without its shader says why in its `style_warnings`. These are the reasons:

- Custom shaders are switched off. They are on by default. `user-shaders` in the `compositor` section of
  [config.kdl](/starting-gnoblin#the-compositor-section) takes `true` or `false` and is read when the compositor starts, so
  a change applies from the next login.
- The source does not validate. The compositor refuses the window's whole effect list, so a shadow written beside the
  shader is not applied either, and the window keeps the effects it had. The compositor's log says
  `an effect was refused` and gives the line and column.
- The renderer does not draw shaders. The software renderer draws none. A renderer that draws them lists `shader` in the
  seat's `effect_kinds`.
- The shader is too slow. A source that takes more than 50 ms in three frames in a row is switched off for ten seconds,
  and the log names its hash. A source switched off three times, or in flight when the graphics device was lost three
  times, is refused for the rest of the session. Make the shader cheaper and write it again.

To switch custom shaders off, set `user-shaders` in `config.kdl`:

```kdl
// ~/.config/gnoblin/config.kdl
compositor {
    user-shaders false
}
```

A plugin writes the same setting:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    model.compositor()?.set_user_shaders(false)?;
    Ok(())
}
```

## Effect programs

A program is an effect of several passes, each a small WGSL function like a shader, drawn into pictures before the frame.
It is how a plugin draws a blur, a glow or any look that needs more than one pass over what is behind a window.

A `ProgramFilter` in a style's `backdrop_filter` gives the windows of that scope a program, so it follows the style's
scopes as other filters do. This one inverts what is behind every window, at half resolution and then at full:

```rust
use gnoblin::stdlib::{ClientStyle, ProgramFilter, ProgramPass};
use gnoblin::stdlib::prelude::*;

const INVERT: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let c = first(uv);
    return vec4<f32>(c.a - c.rgb, c.a);
}";

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let half = ProgramPass {
        downscale: 2,
        ..ProgramPass::new(INVERT.to_owned(), "backdrop".to_owned())
    };
    let full = ProgramPass::new(INVERT.to_owned(), "pass:0".to_owned());
    let program = ProgramFilter::new(vec![half, full]);
    ClientStyle::of_clients(&objects)?.set_backdrop_filter(&[program.into()])?;
    Ok(())
}
```

| Type            | Field       | Accepted values                   | Default  | Effect                                                 |
| --------------- | ----------- | --------------------------------- | -------- | ------------------------------------------------------ |
| `ProgramFilter` | `passes`    | 1 to 20 `ProgramPass` values      | required | Drawn in order                                         |
| `ProgramFilter` | `pad`       | `0` to `2048` logical pixels      | `0`      | Grows the picture beyond the window's rectangle        |
| `ProgramPass`   | `source`    | WGSL text with `fn draw`          | required | The pass's code                                        |
| `ProgramPass`   | `first`     | `backdrop`, `content` or `pass:N` | required | The pass's first input                                 |
| `ProgramPass`   | `second`    | The same inputs, or empty text    | empty    | An optional second input                               |
| `ProgramPass`   | `downscale` | `1`, `2`, `4`, `8`, `16` or `32`  | `1`      | Draws at 1/1, 1/2, 1/4, 1/8, 1/16 or 1/32 of full size |
| `ProgramPass`   | `params`    | Up to 8 numbers                   | none     | Read by the pass as `p`                                |

Each pass draws a picture of the window's rectangle grown by the `pad`, in logical pixels. The last pass draws the
window's glass: the layer under its background and content, faded with the window and cut to its corners.

A pass defines `fn draw(uv, p, t)` and returns a premultiplied colour. Every coordinate is `uv` over the grown rectangle,
from (0, 0) at its top-left to (1, 1) at its bottom-right, whatever the size of the picture.

| Function                          | Answers                                                                          |
| --------------------------------- | -------------------------------------------------------------------------------- |
| `first(uv)`, `second(uv)`         | The pass's first or second input at `uv`; past the edge, the nearest edge pixel. |
| `first_texel()`, `second_texel()` | One pixel of that input, in `uv`.                                                |
| `target_texel()`                  | One pixel of the picture the pass draws, in `uv`.                                |
| `logical_pixel()`                 | One logical pixel, in `uv`.                                                      |
| `node_rect()`                     | The window's rectangle in `uv`: left, top, right, bottom.                        |

An input is `backdrop` (what is behind the window, every secure window black), `content` (the window's own pixels) or
`pass:N` (the picture of an earlier pass, counted from 0). A pass reads `second` only when it names a second input.

Each pass has the limits of a shader. The names `first`, `second`, `first_texel`, `second_texel`, `target_texel`,
`logical_pixel` and `node_rect` belong to the compositor, and a pass reads only a pass before it.

How a window's program is checked:

- A window draws one program: the first `ProgramFilter` of its `backdrop_filter`, and its `style_warnings` name any
  later one.
- The `filter` list refuses a `ProgramFilter`, because a program draws behind the window.
- The style checks the limits above and names the field it refuses, such as `backdropFilter[0].passes[1].first`.
- The compositor then checks every pass's source. On a bad one it refuses the window's whole effect list, which stays as
  it was, and its log names the pass, the line and the column.
- While `user-shaders` is off, the window is drawn without the program and its `style_warnings` say so.

The software renderer does not draw programs, and names the effect `program: unsupported-by-renderer` in the window
node's `skipped`. The compositor switches off a program that takes too long, and the warning is `program: over-budget`.

## Next: blur and layer rules

[Blur and layer rules](/guides/blur-and-layer-rules) blurs behind windows, panels, bars and docks.
