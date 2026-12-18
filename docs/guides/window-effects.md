# Window effects

A window's opacity, corners, shadows, borders, filters and shaders come from its style. A
[plugin](/write-a-plugin) sets the style on every window, on a workspace, on the windows a
query selects, or on one window. A property you do not set is inherited from the scope below.

The bundled plugins draw windows with the stock style, and `config.kdl` has no style settings.

## Set an effect

This puts a shadow on every window:

```rust
use gnoblin::std::{ClientStyle, Shadow};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let style = ClientStyle::of_clients(&objects)?;
    style.set_shadows(&[Shadow {
        x: 0.0,
        y: 8.0,
        blur: 24.0,
        color: "#00000066".into(),
        ..Shadow::default()
    }])?;
    Ok(())
}
```

| Property          | Accepts                                   | Default | Effect                                         |
| ----------------- | ----------------------------------------- | ------- | ---------------------------------------------- |
| `opacity`         | A number from 0 to 1                      | 1       | How see-through the window is.                 |
| `corner_radius`   | A number of at least 0, or one per corner | 0       | Rounds the window's whole frame.               |
| `shadows`         | A list of shadows, at most 8              | none    | Shadows behind the window, or inside it.       |
| `borders`         | A list of borders, at most 8              | none    | Strokes around the frame.                      |
| `background`      | A colour, or empty text for none          | none    | Fills the window's shape below its content.    |
| `backdrop_filter` | A list of filters, at most 8              | none    | Shaders and programs over what is behind it.   |
| `filter`          | A list of filters, at most 8              | none    | Blurs, grades or shades the window's own look. |

Each property has a getter and a `set_` method, such as `set_corner_radius(..)`. A colour is `#rgb`, `#rgba`, `#rrggbb` or
`#rrggbbaa`.

The entries of the list properties have their own fields:

| Type                                                   | Field                                                  | Accepted values                | Default     | Effect                                              |
| ------------------------------------------------------ | ------------------------------------------------------ | ------------------------------ | ----------- | --------------------------------------------------- |
| `Shadow`                                               | `x`, `y`                                               | Pixels                         | `0`         | Offsets the shadow                                  |
| `Shadow`                                               | `blur`                                                 | `0` to `100`                   | `12`        | Softens the edge                                    |
| `Shadow`                                               | `spread`                                               | `-100` to `100`                | `0`         | Grows or shrinks the shadow                         |
| `Shadow`                                               | `color`                                                | A colour                       | `#00000080` | The shadow's colour                                 |
| `Shadow`                                               | `inset`                                                | `true`, `false`                | `false`     | `true` lays it inside the window's edge             |
| `Border`                                               | `width`                                                | Pixels, at least `0`           | `1`         | The stroke's thickness                              |
| `Border`                                               | `color`                                                | A colour                       | `#ffffff`   | The stroke's colour                                 |
| `Border`                                               | `offset`                                               | Pixels from the edge           | `0`         | Different offsets make concentric rings             |
| `Border`                                               | `inset`                                                | `true`, `false`                | `false`     | `true` draws it inside the edge                     |
| `CornerRadius`                                         | `all`                                                  | Pixels, at least `0`           | `0`         | One radius for every corner                         |
| `CornerRadius`                                         | `top_left`, `top_right`, `bottom_right`, `bottom_left` | Pixels, at least `0`           | `0`         | One radius for each corner; give all four           |
| `BlurFilter`                                           | `radius`                                               | `0` to `100`                   | `12`        | How far the blur spreads                            |
| `SaturateFilter`, `BrightnessFilter`, `ContrastFilter` | `amount`                                               | `0` to `2`                     | `1`         | `1` is no change                                    |
| `ShaderFilter`                                         | `source`, `params`                                     | WGSL text, and up to 8 numbers | required    | Runs a [shader of your own](#write-your-own-shader) |

The first shadow of the list is on top. A border is drawn over the window's content and titlebar, and under its popups.

The reference lists every field: [Style](/reference/std/style), [Shadow](/reference/std/types/style#shadow),
[Border](/reference/std/types/style#border), [CornerRadius](/reference/std/types/style#corner_radius) and [Filter](/reference/std/types/style#filter).

### Choose which windows

A window takes, for each property, the highest of these scopes that sets it. From lowest to highest:

| Scope                                    | Applies to                                |
| ---------------------------------------- | ----------------------------------------- |
| The built-in defaults                    | Every window.                             |
| `ClientStyle::of_clients`                | Every window, current and future.         |
| `ClientStyle::of_workspace`              | The windows of that workspace.            |
| `where_` on a style, with a `StyleQuery` | The windows that match, while they match. |
| `ClientStyle::of_client`                 | That one window.                          |

A workspace that sets only `corner_radius` leaves the shadows to the global style, and a list you assign replaces the
inherited list whole. Of two `where_with` selections the higher `priority` wins, and of equal ones the one whose style was
set later. A window that stops matching a selection loses its values at once.

A query selects windows by fields such as `app_id`. Its `scheme` field selects on the session's colour scheme instead of
the window: see [Style windows by the scheme](/guides/appearance#style-windows-by-the-scheme).

To inspect a scope:

- `is_set(property)` says whether the scope sets a property.
- `unset(property)` takes it back to inheriting.
- `computed_style` is the resolved result for a window, with the scope each property came from in `origin`.

A value outside its range is refused with the path of the property, such as `Client#42.style.shadows: holds at most 8
entries, got 9`, as an `Err`. The earlier value stays.

A list you read from a style is a copy. Change it and write it back, or edit it in place with the style's list objects:
`shadow_list()`, `border_list()`, `filter_list()` and `backdrop_filter_list()`. Their methods are:

- `add`, `insert` and `replace`
- `remove(index)`, `clear` and `unset`

The first change to a list a scope inherits gives that scope its own copy, and nobody else's list changes.

### Blur what is behind a window

The compositor has no blur of its own behind a window.

- A `BlurFilter`, `SaturateFilter`, `BrightnessFilter` or `ContrastFilter` in a `backdrop_filter` is kept in the list
  but not drawn, and the window's `style_warnings` say so.
- A blur behind a window is an [effect program](#effect-programs), which is what the bundled `blur` plugin writes: see
  [Blur behind windows](#blur-behind-windows).

## What each renderer draws

GLES and Vulkan draw every effect. The software renderer draws every effect but your own shader, which needs a GPU, and a
window with a shader is drawn without it. A property that no renderer draws is still stored and reported in the window's
`computed_style`.

- A shadow follows the window's frame, the titlebar included. An inset shadow follows the window's own shape.
- A filter's grades and blur apply to everything the window's layer paints: shadows, background, content and borders.
  Its blur spills past the layer's edge.
- A per-corner radius is drawn as the largest of the four, and the style reports it as `not applied`.
- A window holds at most 16 effects in all.
- A window placed in 3D (a `z`, a tilt or a perspective) draws its shadows, background, borders and rounded corners on its
  own plane on GLES and Vulkan. A filter, a shader and a program are not drawn on it, and its `skipped` list names them
  `unsupported-effect-on-3d`. The software renderer draws a 3D window with none of its effects.
- On Vulkan an outer shadow fades with the window's opacity, as in CSS.

`style_warnings` lists what a limit of the renderer or the compositor changed for a window, in the form
`not applied: style.<property>: <reason>`.

## Bend a window with a mesh

A window's `mesh` bends it: wobbly windows, a page curl, a ripple. The mesh is a grid of cells over the window, and an
offset in logical pixels for each corner point of the grid. The window's content, titlebar, popups, shadow and border
bend with it as one sheet. To animate it, set it in a [frame hook](#animate-a-mesh-each-frame).

The bundled `wobbly` plugin bends a window while a pointer button drags it, and when it resizes or opens. A window moved with
no pointer button held (a keyboard move, a snap, a slide to another workspace, a window placed as it opens) does not wobble.

This plugin bends the focused window's bottom edge 40 pixels to the right, and straightens it on `Super+B`:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // 1 column, 4 rows: the 2 x 5 grid points row by row, each moved by `[dx, dy]`.
    let mut mesh = vec![1.0, 4.0];
    for row in 0..=4 {
        let dx = 40.0 * f64::from(row) / 4.0;
        mesh.extend([dx, 0.0, dx, 0.0]);
    }
    for window in g.host().windows()? {
        if window.is_focused()? {
            window.set_mesh(&mesh)?;
        }
    }
    // An empty list draws the window flat again.
    g.host().bind("Super+b", |host| -> gnoblin::Result<()> {
        for window in host.windows()? {
            if window.is_focused()? {
                window.set_mesh(&[])?;
            }
        }
        Ok(())
    })?;
    Ok(())
}
```

| `mesh`                         | Means                                                                                               |
| ------------------------------ | --------------------------------------------------------------------------------------------------- |
| `[]`                           | No mesh: the window is a plain rectangle (the default).                                             |
| `[columns, rows, dx, dy, ...]` | 1 to 64 cells a side, then `(columns + 1) x (rows + 1)` offset pairs, row by row from the top-left. |

- An offset is at most 16384 pixels either way. A list of the wrong shape is refused with `bad-value`.
- A list holds at most 4096 numbers, so a mesh has at most about 44 x 44 cells. 8 x 8 is smooth for a wobble.
- A point outside the window, such as a shadow's edge, moves as the nearest point of the window's edge.
- Where the window was and is bent is redrawn when the mesh changes.
- GLES and Vulkan draw a mesh. The software renderer draws the window flat and its `skipped` list names
  `mesh: unsupported-by-renderer`. A blur filter's picture is drawn unbent. A program's glass bends with the window
  but reads what is behind the window where it rests.
- A mesh on a window in 3D bends it on its plane.

### Animate a mesh each frame

A frame hook runs on the compositor's thread just before each frame is composed. Its `frame.writer` sets a window's
`mesh` for that frame, so the bend is drawn in the frame it is computed for, with no transaction. This plugin sways the
bottom edge of every window open when it starts:

```rust
use gnoblin::Gnoblin;
use gnoblin::hooks::FrameInfo;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let windows: Vec<_> = g.host().windows()?.iter().map(|window| window.id()).collect();
    g.host().frame_hook(None, move |frame: &FrameInfo<'_>| {
        // Only a frame about to be composed has a writer.
        let Some(writer) = frame.writer else {
            return false;
        };
        let dx = 20.0 * (frame.time_ns as f64 / 1e9).sin();
        // One cell: the top corners stay, the bottom ones move by dx.
        let mesh = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, dx, 0.0, dx, 0.0];
        for &window in &windows {
            // A window that closed refuses the write; the others still sway.
            let _ = writer.set_mesh(window, &mesh);
        }
        // Draw the next frame too.
        true
    })?;
    Ok(())
}
```

- `writer.rect(window)` is the window's place and size as the same frame draws them, so a bend can follow a move
  that frame makes.
- A mesh set this way lasts while the hook sets it each frame. In the first frame it is not set, the window shows the
  `mesh` your tree holds, flat by default. Your tree never holds the frame's mesh.
- The bundled `wobbly` plugin works this way. [Hooks](/reference/hooks#set-a-mesh-for-the-frame) has the rules.

## Draw in perspective

A `camera` node whose `projection` is `perspective` is a space: the nodes under it are drawn with depth, as an eye in
front of it sees them. The bundled `cube` plugin is built this way.

- The eye stands where the camera's rectangle fills its view exactly, so a child at depth 0 is drawn at its own size.
- A child with a larger `z` is nearer the eye, and one with a smaller `z` is further away.
- A child turned about its vertical axis draws its far edge smaller.
- A `buffer` whose pixels are all opaque, at full opacity and with square corners, hides what is behind it. The other
  nodes are drawn from the back to the front by their middles, so put a node at least a pixel in front of an opaque
  buffer to show it on that buffer.

This plugin shows the focused window again on a card in the middle of the first monitor, turned 30 degrees away:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let space = host.create_node("camera")?;
    space.set("band", "overlay")?;
    for (key, value) in [("width", 1280.0), ("height", 720.0), ("fov", 50.0), ("far", 10000.0)] {
        space.set(key, value)?;
    }
    space.set("projection", "perspective")?;
    host.insert_on_top(&space)?;
    for window in host.windows()? {
        if window.is_focused()? {
            // A `view` draws another node, here the window, as a picture.
            let card = host.create_node("view")?;
            for (key, value) in [("x", 320.0), ("y", 180.0), ("width", 640.0), ("height", 360.0)] {
                card.set(key, value)?;
            }
            // A rotation is in radians: 30 degrees about the vertical axis.
            card.set("rotation", vec![0.0, 30f64.to_radians(), 0.0])?;
            card.set("source", window.id())?;
            // Clear round the window, so its shadow and rounded corners are not on a black box.
            card.set("transparent", true)?;
            card.insert_into(&space, None)?;
        }
    }
    Ok(())
}
```

| Key          | Means                                                                                     |
| ------------ | ----------------------------------------------------------------------------------------- |
| `projection` | `perspective` makes the camera a space; `orthographic` (the default) and `stereo` do not. |
| `fov`        | The eye's vertical angle in degrees, above 0 and below 180. The default is 60.            |
| `near`       | How near the eye a point is still drawn, in logical pixels. The default is 0.1.           |
| `far`        | How far from the eye a point is still drawn, in logical pixels. The default is 1000.      |

- A camera with no height, an `fov` outside the range, or a `near` that is not above 0 and below `far` draws its children
  flat.
- Everything in the space is redrawn when anything in it changes.

### Show a window on a view

A `view` draws its `source` node, and everything under it, into a picture. A window on a view looks as it does on the
monitor: its titlebar, rounded corners, shadow and border are on the picture, in perspective too, and also while the
window is hidden in its own place.

| Key           | Means                                                                                                         |
| ------------- | ------------------------------------------------------------------------------------------------------------- |
| `source`      | The node to draw, such as a window.                                                                           |
| `camera`      | A `camera` node to look through. Without one, the view shows the source from its top-left corner, unscaled.   |
| `transparent` | `true` leaves the picture clear where the source draws nothing. `false` (the default) starts it opaque black. |

- To show a window's whole frame, size the view to the window's `extent`, the area its titlebar and shadow reach, and give
  it an orthographic camera centred on that area. The `cube` plugin does this for each window on a face.
- Without `transparent`, a window's shadow and rounded corners sit on a black box.
- A capture of a transparent view reads alpha 0 where the source draws nothing.
- On a monitor with a scale above 1, a view is drawn at that scale, as sharp as the window it shows. A capture of the
  view is still its `width` by `height` in pixels.

## Write your own shader

A shader is a small GPU program that decides the colour of each pixel of a window. A `ShaderFilter` in a style's `filter`
or `backdrop_filter` list gives a window one. The shaders of `backdrop_filter` come first, then those of `filter`.

```rust
use gnoblin::std::{ClientStyle, Filter, ShaderFilter};
use gnoblin::std::prelude::*;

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
outside 0 to 1 reads the nearest edge pixel. This one draws the window over a sideways smear of the backdrop. Set it with
`params: [0.01]`:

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

The compositor checks every source when you write it, so a bad shader is refused the same way on every renderer.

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

A window without its shader says why in its `style_warnings`:

- **Custom shaders are switched off.** They are on by default. `user-shaders` in the `compositor` section of
  [config.kdl](/starting-gnoblin#the-compositor-section) takes `true` or `false` and is read when the compositor starts, so a
  change applies from the next login.
- **The source does not validate.** The compositor refuses the window's whole effect list, so a shadow written beside the
  shader is not applied either, and the window keeps the effects it had. The compositor's log says `an effect was
refused` and gives the line and column.
- **The renderer does not draw shaders.** The software renderer has no shader compiler. A GPU renderer lists `shader` in
  the seat's `effect_kinds`.
- **The shader is too slow.** A source that takes more than 50 ms in three frames in a row is switched off for ten
  seconds, and the log names its hash. A source switched off three times, or in flight when the graphics device was lost
  three times, is refused for the rest of the session. Make the shader cheaper and write it again.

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
use gnoblin::std::{ClientStyle, ProgramFilter, ProgramPass};
use gnoblin::std::prelude::*;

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

| Type            | Field       | Accepted values                   | Default  | Effect                                          |
| --------------- | ----------- | --------------------------------- | -------- | ----------------------------------------------- |
| `ProgramFilter` | `passes`    | 1 to 20 `ProgramPass` values      | required | Drawn in order                                  |
| `ProgramFilter` | `pad`       | `0` to `2048` logical pixels      | `0`      | Grows the picture beyond the window's rectangle |
| `ProgramPass`   | `source`    | WGSL text with `fn draw`          | required | The pass's code                                 |
| `ProgramPass`   | `first`     | `backdrop`, `content` or `pass:N` | required | The pass's first input                          |
| `ProgramPass`   | `second`    | The same inputs, or empty text    | empty    | An optional second input                        |
| `ProgramPass`   | `downscale` | `1`, `2`, `4` or `8`              | `1`      | Draws at full, half, quarter or eighth size     |
| `ProgramPass`   | `params`    | Up to 8 numbers                   | none     | Read by the pass as `p`                         |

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

The limits of a shader apply to each pass. A program also has these limits:

- At most 20 passes, and one program on a window.
- `pad` from 0 to 2048.
- A pass reads only a pass before it.
- The names `first`, `second`, `first_texel`, `second_texel`, `target_texel`, `logical_pixel` and `node_rect` belong to the
  compositor.

How a window's program is checked:

- A window draws one program: the first `ProgramFilter` of its `backdrop_filter`, and its `style_warnings` name any
  later one.
- The `filter` list refuses a `ProgramFilter`, because a program draws behind the window.
- The style checks the limits above and names the field it refuses, such as `backdropFilter[0].passes[1].first`.
- The compositor then checks every pass's source. On a bad one it refuses the window's whole effect list, which stays as
  it was, and its log names the pass, the line and the column.
- While `user-shaders` is off, the window is drawn without the program and its `style_warnings` say so.

GLES and Vulkan draw programs. The software renderer does not, and names the effect `program: unsupported-by-renderer`
in the window node's `skipped`. A program that takes too long is switched off, and its warning is `program: over-budget`.

## Blur behind windows

The bundled `blur` plugin draws a blur behind the windows its block's rules name, as an effect program. With no `rule`
in the block, no window is blurred whole; a window whose client asks for a blur region is blurred behind that region (see
[Blur behind a panel or popup](#blur-behind-a-panel-or-popup)). A translucent window shows the blur; an opaque window
hides it.

```kdl
blur {
    // Defaults for every rule below
    radius 12
    tint red=1.0 green=1.0 blue=1.0 alpha=0.1
    // Blur terminal windows a little less than the default
    rule "terminals" {
        window app-id-regex="^(foot|kitty)$" type="normal"
        radius 8
    }
    // Blur the launcher's window with the defaults
    rule "menus" {
        window {
            app-id "wofi"
        }
    }
}
```

The settings of the block are the defaults:

| Key         | Value                                                         | Default |
| ----------- | ------------------------------------------------------------- | ------- |
| `radius`    | The blur radius in logical pixels, 0 to 100; 0 blurs nothing  | 12      |
| `passes`    | How many times the blur runs over the picture, 1 to 8         | 3       |
| `downscale` | Blur at full resolution (1), or a half, quarter or eighth     | 2       |
| `noise`     | Grain, 0 to 1                                                 | 0       |
| `tint`      | `red`, `green`, `blue` and `alpha`, each 0 to 1, all needed   | none    |
| `grade`     | `saturation`, `brightness` and `contrast`, each a gain 0 to 2 | 1 each  |

`tint` and `grade` take their keys as properties (`grade saturation=1.2`) or as children (`grade { saturation 1.2 }`).

Each `rule "name" { … }` names windows with one `window`, which takes the tests of a
[window rule's `match`](/guides/window-rules) in either form: `window app-id="foot"` or `window { app-id "foot" }`.

- A rule may also set any of the settings above; they replace the block's for its windows only.
- Give each rule its own name: rules of different names never replace one another.
- When several rules match a window, the last one written decides, and a rule with `radius 0` leaves its windows
  unblurred.

A mistake is logged with its file and line. A setting with a mistake keeps the value it would have had, and a rule with
no `window`, or a `window` with a mistake, is left out. A saved change applies at once to every open window. A window is
matched again when its title or app id changes.

The plugin gives each window it blurs one style selection with a `ProgramFilter` in its `backdrop_filter`. A plugin
that sets the same window's `backdrop_filter` at a higher scope wins, as with any style.

## Blur behind a panel or popup

A plugin or an app that draws its own panel asks for blur behind it with the `ext-background-effect-v1` protocol and its `blur`
capability. This is separate from the style.

1. Create a `wl_region` in surface-local coordinates.
2. Set it as the effect's blur region.
3. Commit the surface with the matching buffer.

The compositor copies the region at the commit, takes out the subtracted rectangles, and clips it to the surface. A null or
empty region removes it on the next commit.

The window's node holds the region as `blur_region`: four numbers for each rectangle (`x`, `y`, `width` and `height`), in
logical pixels from the window's top-left. The rectangles do not overlap. A region cut into more than 64 rectangles is
given as the one rectangle that holds them all. The list is empty while the client asks for no blur.

The protocol sends a shape and no strength, and the compositor draws nothing for it itself. The bundled `blur` plugin
draws it with the look of its [block](#blur-behind-windows): behind the region's rectangles only, and nothing elsewhere.

A window a rule names is blurred whole, with its rule's settings, whatever region it asks for. A region of more than 32
rectangles is blurred behind the one rectangle that holds them all.

## Bars, docks and launchers

Bars, docks, launchers and on-screen displays that apps such as waybar, fuzzel or swayosd draw are layer surfaces, not
windows, so window rules and the style do not reach them. The bundled `layer-rules` plugin gives them a look by the
namespace their app names them with and the layer they asked for:

```kdl
layer-rules {
    rule "bar" {
        match namespace="waybar" layer="top"
        blur true
        ignore-alpha 0.3
        opacity 0.9
        corner-radius 8
    }
    rule "dimmer" {
        match {
            namespace-regex "^wl-dim"
        }
        no-input true
    }
}
```

`match` takes its tests as properties or as children, and a surface matches when every test holds. A rule with no
`match` matches every layer surface.

| Test              | Value                                       |
| ----------------- | ------------------------------------------- |
| `namespace`       | The namespace the app gave the surface      |
| `namespace-regex` | A regular expression the namespace contains |
| `layer`           | `background`, `bottom`, `top` or `overlay`  |

What a rule gives a surface while it matches:

| Key             | Value                                                                     | Default |
| --------------- | ------------------------------------------------------------------------- | ------- |
| `blur`          | `true`: the [blur](#blur-behind-windows) plugin's blur behind the surface | `false` |
| `ignore-alpha`  | 0 to 1: blur only where the surface is more opaque than this              | none    |
| `opacity`       | 0 to 1                                                                    | 1       |
| `corner-radius` | Logical pixels, at least 0                                                | 0       |
| `no-input`      | `true`: the pointer passes through the surface to what is under it        | `false` |

- The blur has the look of the `blur` block's settings, and needs the `blur` plugin on.
- `ignore-alpha` keeps a bar with transparent gaps from being blurred in the gaps.
- With `no-input`, the surface's popups still take the pointer, and the keyboard is not changed.
- When several rules match a surface, the last one written decides each key it sets.

A surface keeps the layer its app asked for: a rule cannot move a bar above or below windows.

A mistake is logged with its file and line, and leaves its rule out. A saved change applies at once to every surface,
and a key no rule gives a surface any more goes back to its default.

## Next: animations

[Animations](/guides/animations) moves a window from one state to the next over time.
