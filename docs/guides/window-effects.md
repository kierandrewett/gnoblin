# Window effects

A window's opacity, corners, shadows, borders, blur and shaders come from its style. You set the style in your
[shell file](/guides/configuration-files), on every window, on a workspace, on the windows a query selects, or on one
window. A property you do not set is inherited from the scope below.

## Set an effect

This puts a shadow on every window and makes foot slightly translucent:

::: tabs

```typescript
import "gnoblin/std";

gnoblin.clients.style.shadows = [{ x: 0, y: 8, blur: 24, color: "#00000066" }];
gnoblin.clients.where({ appId: "foot" }).style.opacity = 0.92;
```

```python
from gnoblin.std import ClientStyle, Shadow, StyleQuery

style = ClientStyle.of_clients()
style.shadows = [Shadow(x=0, y=8, blur=24, color="#00000066")]
ClientStyle.of_clients().where(StyleQuery(app_id="foot")).opacity = 0.92
```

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

:::

| Property         | Accepts                                   | Default | Effect                                         |
| ---------------- | ----------------------------------------- | ------- | ---------------------------------------------- |
| `opacity`        | A number from 0 to 1                      | 1       | How see-through the window is.                 |
| `cornerRadius`   | A number of at least 0, or one per corner | 0       | Rounds the window's whole frame.               |
| `shadows`        | A list of shadows, at most 8              | none    | Shadows behind the window, or inside it.       |
| `borders`        | A list of borders, at most 8              | none    | Strokes around the frame.                      |
| `background`     | A colour, or empty text for none          | none    | Fills the window's shape below its content.    |
| `backdropFilter` | A list of filters, at most 8              | none    | Blurs and grades what is behind the window.    |
| `filter`         | A list of filters, at most 8              | none    | Blurs, grades or shades the window's own look. |

Python spells the names `corner_radius` and `backdrop_filter`. Rust has a getter and a `set_` method for each, such as
`set_corner_radius(..)`. A colour is `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.

- **Shadow:** `x` and `y` offset it (default 0), `blur` softens the edge from 0 to 100 (default 12), `spread` grows it from
  -100 to 100 (default 0), and `color` defaults to `#00000080`. An `inset` shadow lies inside the window's edge. The first
  shadow of the list is on top.
- **Border:** `width` (at least 0, default 1), `color` (default `#ffffff`), `offset` from the edge in pixels (default 0)
  and `inset` (default false). Borders with different offsets make concentric rings.
- **Corner radius:** one number for every corner, or a record with `all`, or all four of `topLeft`, `topRight`,
  `bottomRight` and `bottomLeft`.
- **Filters:** `BlurFilter` has a `radius` from 0 to 100 (default 12). `SaturateFilter`, `BrightnessFilter` and
  `ContrastFilter` have an `amount` from 0 to 2 (default 1, no change). `ShaderFilter` runs a [shader of your
  own](#write-your-own-shader). TypeScript and Python also take a one-key shorthand, such as `{ blur: 24 }`.

The reference lists every field: [Style](/reference/std/style), [Shadow](/reference/std/types/style#shadow),
[Border](/reference/std/types/style#border), [CornerRadius](/reference/std/types/style#corner_radius) and [Filter](/reference/std/types/style#filter).

### Choose which windows

A window takes, for each property, the highest of these scopes that sets it. From lowest to highest:

| Scope                          | Applies to                               |
| ------------------------------ | ---------------------------------------- |
| The built-in defaults          | Every window.                            |
| `gnoblin.clients.style`        | Every window, current and future.        |
| `workspace.clients.style`      | The windows of that workspace.           |
| `clients.where({ ... }).style` | The windows that match, while they match |
| `client.style`                 | That one window.                         |

A workspace that sets only `cornerRadius` leaves the shadows to the global style, and a list you assign replaces the inherited list
whole. Of two `where` selections the higher `priority` wins, and of equal ones the one whose style was set later. A window that
stops matching a selection loses its values at once.

A `where` query selects windows by fields such as `appId`. Its `scheme` field selects on the session's colour scheme instead of
the window: see [Style windows by the scheme](/guides/appearance#style-windows-by-the-scheme).

To inspect a scope:

- `style.isSet(property)` says whether the scope sets a property.
- `style.unset(property)` takes it back to inheriting.
- `client.computedStyle` is the resolved result, with the scope each property came from in `origin`.

A value outside its range is refused with the path of the property, such as `Client#42.style.shadows: holds at most 8
entries, got 9`. The earlier value stays. A TypeScript shell gets a thrown `GnoblinError`, Python raises `GnoblinError`
and Rust returns an `Err`.

A list you read from a style is a copy. Change it and write it back, or edit it in place with the style's list objects:
`shadowList()`, `borderList()` and `filterList()`. Their methods are:

- `add`, `insert` and `replace`
- `remove(index)`, `clear` and `unset`

The first change to a list a scope inherits gives that scope its own copy, and nobody else's list changes.

### Frost a window

A frosted window is a blur and a little saturation behind it:

::: tabs

```typescript
import "gnoblin/std";

gnoblin.clients.where({ appId: "foot" }).style.backdropFilter = [{ blur: 24 }, { saturate: 1.35 }];
```

```python
from gnoblin.std import BlurFilter, ClientStyle, SaturateFilter, StyleQuery

style = ClientStyle.of_clients().where(StyleQuery(app_id="foot"))
style.backdrop_filter = [BlurFilter(radius=24.0), SaturateFilter(amount=1.35)]
```

```rust
use gnoblin::std::{BlurFilter, ClientStyle, SaturateFilter};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let style = ClientStyle::of_clients(&objects)?;
    style.set_backdrop_filter(&[BlurFilter::default().into(), SaturateFilter::default().into()])?;
    Ok(())
}
```

:::

A grade on the backdrop takes effect only with a blur behind the window. Translucent windows show the blur; an opaque
window hides it.

## What each renderer draws

GLES and Vulkan draw every effect. The software renderer draws every effect but your own shader, which needs a GPU, and a
window with a shader is drawn without it. A property that no renderer draws is still stored and reported in the window's
`computedStyle`, so a config that sets it keeps working when the renderer learns to draw it.

- A shadow follows the window's frame, the titlebar included. An inset shadow follows the window's own shape.
- A filter's grades and blur apply to everything the window's layer paints: shadows, background, content and borders.
  Its blur spills past the layer's edge.
- A per-corner radius is drawn as the largest of the four, and the style reports it as `not applied`.
- A window holds at most 16 effects in all. A window placed in 3D draws no shadow, border or blur, and keeps its corner radius.
- On Vulkan an outer shadow fades with the window's opacity, as in CSS.

`client.styleWarnings` (`client.style_warnings` in Python, `client.style_warnings()?` in Rust) lists what a limit of the
renderer or the compositor changed, in the form `not applied: style.<property>: <reason>`.

## Write your own shader

A shader is a small GPU program that decides the colour of each pixel of a window. A `ShaderFilter` in a style's `filter`
or `backdropFilter` list gives a window one. The shaders of `backdropFilter` come first, after its blur, then those of
`filter`.

::: tabs

```typescript
import { gnoblin } from "gnoblin";
import { ShaderFilter } from "gnoblin/std";

const tint = `
fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let tint = vec3<f32>(p[0], p[1], p[2]) * c.a;
    return vec4<f32>(mix(c.rgb, tint, p[3]), c.a);
}
`;

gnoblin.clients.style.filter = [new ShaderFilter({ source: tint, params: [1.0, 0.55, 0.2, 0.25] })];
```

```python
from gnoblin.std import ClientStyle, ShaderFilter

TINT = """
fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {
    let tint = vec3<f32>(p[0], p[1], p[2]) * c.a;
    return vec4<f32>(mix(c.rgb, tint, p[3]), c.a);
}
"""

ClientStyle.of_clients().filter = [ShaderFilter(source=TINT, params=[1.0, 0.55, 0.2, 0.25])]
```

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

:::

With these numbers the shader moves every pixel a quarter of the way towards orange: white becomes `(1, 0.8875, 0.8)` and
black `(0.25, 0.1375, 0.05)`. The window's shape, corners, shadow and border do not change. The same shader is in
`examples/19-shader-tint/` of the source tree, in all three languages.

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

- Secure windows, the lock screen, authentication prompts and the lock card read as opaque black.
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

A window without its shader says why in `client.styleWarnings`:

- **Custom shaders are switched off.** They are on by default. `compositor.userShaders` (`user_shaders` in Python and
  Rust) takes `true` or `false` and is read when the compositor starts, so a change applies from the next login.
  `gnoblin.compositor.reset("user_shaders")` takes it back to the default.
- **The source does not validate.** The compositor refuses the window's whole effect list, so a shadow written beside the
  shader is not applied either, and the window keeps the effects it had. The compositor's log says `an effect was
refused` and gives the line and column.
- **The renderer does not draw shaders.** The software renderer has no shader compiler. A GPU renderer lists `shader` in
  the seat's `effect_kinds`.
- **The shader is too slow.** A source that takes more than 50 ms in three frames in a row is switched off for ten
  seconds, and the log names its hash. A source switched off three times, or in flight when the graphics device was lost
  three times, is refused for the rest of the session. Make the shader cheaper and write it again.

To switch custom shaders off:

::: tabs

```typescript
gnoblin.compositor.userShaders = false;
```

```python
from gnoblin import Gnoblin

gnoblin = Gnoblin.get()

gnoblin.compositor.user_shaders = False
```

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    model.compositor()?.set_user_shaders(false)?;
    Ok(())
}
```

:::

## Blur behind a panel or popup

A shell or app that draws its own panel asks for blur behind it with the `ext-background-effect-v1` protocol and its `blur`
capability. This is separate from the style. Blur follows the surface's alpha, so transparent margins and shadows stay
sharp.

1. Create a `wl_region` in surface-local coordinates.
2. Set it as the effect's blur region.
3. Commit the surface with the matching buffer.

The compositor copies the region, keeps holes and disjoint rectangles, and clips it to the surface. A null or empty region
removes blur on the next commit. Destroying the effect returns the surface to the blur a style gives it, if any.

The protocol sends a shape and no strength: client requests get a radius of 24. The blur fades with the surface's own
alpha, so a panel's fade-in and fade-out need no help from the client. Layer surfaces in the same stack layer share one
backdrop captured before the layer paints, so adjacent panels do not sample each other's tint.
