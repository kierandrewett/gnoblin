# Window effects

A window's opacity, corners, shadows, borders, filters and shaders come from its style. A
[plugin](/write-a-plugin) sets the style on every window, on a workspace, on the windows a
query selects, or on one window. A property you do not set is inherited from the scope below.

The bundled plugins draw windows with the stock style, and `config.kdl` has no style settings.

## Set an effect

This plugin puts a shadow on every window, current and future, when it loads. It is a whole `src/lib.rs`;
[Write a plugin](/write-a-plugin) shows how to build it and load it into your session:

```rust
use gnoblin::stdlib::{ClientStyle, Shadow};
use gnoblin::stdlib::prelude::*;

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

![Two terminals, each with a soft shadow below and around it, over a pale gradient](../images/gnoblin-window-shadows.png)

Each property has a getter and a `set_` method, such as `set_corner_radius(..)`. A set value applies to the scope's windows
at once.

| Property          | Rust type      | Accepted values                      | Default | Effect                                        |
| ----------------- | -------------- | ------------------------------------ | ------- | --------------------------------------------- |
| `opacity`         | `f64`          | `0` (invisible) to `1` (opaque)      | `1`     | How see-through the window is                 |
| `corner_radius`   | `CornerRadius` | One radius, or one for each corner   | `0`     | Rounds the window's whole frame               |
| `shadows`         | `Vec<Shadow>`  | Up to 8 shadows; the first is on top | none    | Shadows behind the window, or inside it       |
| `borders`         | `Vec<Border>`  | Up to 8 borders                      | none    | Strokes over the frame, under popups          |
| `background`      | `String`       | A colour, or `""` for none           | none    | Fills the window's shape below its content    |
| `backdrop_filter` | `Vec<Filter>`  | Up to 8 filters                      | none    | Shaders and a program over what is behind it  |
| `filter`          | `Vec<Filter>`  | Up to 8 filters                      | none    | Blurs, grades or shades the window's own look |

A colour is text in one of the forms `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`. The last digits are the alpha: `00` is
transparent and `ff` opaque.

Sizes, offsets and radii are in logical pixels. On a display at 200% scale, one logical pixel is two pixels of the screen.

### Corners

A `CornerRadius` gives one radius to every corner with `all`, or one to each corner with all four corner fields. A mix of
`all` and a corner is refused.

| Field          | Accepted values                    | Default | Effect                         |
| -------------- | ---------------------------------- | ------- | ------------------------------ |
| `all`          | `Some(radius)`, `0` or more pixels | `None`  | The radius of every corner     |
| `top_left`     | `Some(radius)`, `0` or more pixels | `None`  | The radius of the top left     |
| `top_right`    | `Some(radius)`, `0` or more pixels | `None`  | The radius of the top right    |
| `bottom_right` | `Some(radius)`, `0` or more pixels | `None`  | The radius of the bottom right |
| `bottom_left`  | `Some(radius)`, `0` or more pixels | `None`  | The radius of the bottom left  |

For example, `CornerRadius { all: Some(12.0), ..CornerRadius::default() }` rounds every corner by 12 pixels.

### Shadows

| Field    | Accepted values        | Default     | Effect                                               |
| -------- | ---------------------- | ----------- | ---------------------------------------------------- |
| `x`      | Any number of pixels   | `0`         | Moves the shadow right, or left when negative        |
| `y`      | Any number of pixels   | `0`         | Moves the shadow down, or up when negative           |
| `blur`   | `0` to `100` pixels    | `12`        | How far the edge fades; `0` is a hard edge           |
| `spread` | `-100` to `100` pixels | `0`         | Grows the shadow on every side, or shrinks it        |
| `color`  | A colour               | `#00000080` | The shadow's colour: half-transparent black          |
| `inset`  | `true`, `false`        | `false`     | `true` casts the shadow inwards from the window edge |

### Borders

| Field    | Accepted values        | Default   | Effect                                                   |
| -------- | ---------------------- | --------- | -------------------------------------------------------- |
| `width`  | `0` to `100` pixels    | `1`       | The stroke's thickness; `0` draws nothing                |
| `color`  | A colour               | `#ffffff` | The stroke's colour                                      |
| `offset` | `-100` to `100` pixels | `0`       | The gap from the frame's edge; negative crosses the edge |
| `inset`  | `true`, `false`        | `false`   | `true` draws the stroke inside the frame                 |

Borders with different offsets make concentric rings. Keep `width` and `offset` in these ranges: the style takes larger
values, but the window then keeps its earlier effects.

### Filters

A filter list holds any of these types. Write one as a `Filter` with `.into()`, such as `BlurFilter { radius: 18.0 }.into()`.

| Type               | Field    | Accepted values                    | Default  | Effect                                                                                              |
| ------------------ | -------- | ---------------------------------- | -------- | --------------------------------------------------------------------------------------------------- |
| `BlurFilter`       | `radius` | `0` to `100` pixels                | `12`     | How far the blur spreads: a Gaussian of sigma `radius / 2`, one pass of the `blur` plugin's program |
| `SaturateFilter`   | `amount` | `0` to `2`                         | `1`      | `0` is grey, `1` no change and `2` the most colour                                                  |
| `BrightnessFilter` | `amount` | `0` to `2`                         | `1`      | `1` is no change; lower is darker                                                                   |
| `ContrastFilter`   | `amount` | `0` to `2`                         | `1`      | Contrast about mid grey; `1` is no change                                                           |
| `ShaderFilter`     | `source` | WGSL text, not blank, up to 16 KiB | required | Runs a [shader of your own](/guides/shaders-and-programs#write-your-own-shader)                     |
| `ShaderFilter`     | `params` | Up to 8 finite numbers             | none     | What the shader reads as `p[0]` to `p[7]`                                                           |
| `ProgramFilter`    | `passes` | 1 to 20 passes                     | required | Runs an [effect program](/guides/shaders-and-programs#effect-programs)                              |
| `ProgramFilter`    | `pad`    | `0` to `2048` pixels               | `0`      | How far around the window the passes read and draw                                                  |

- Only `backdrop_filter` takes a `ProgramFilter`; `filter` refuses it.
- A `ShaderFilter` and a `ProgramFilter` are drawn while `user-shaders` in the `compositor` section of `config.kdl` is
  `true`, the default. A change to `user-shaders` takes effect when Gnoblin restarts.

The reference has the [ClientStyle methods](/reference/std/style) and the [style types](/reference/std/types/style).

### Choose which windows

Each scope is a `ClientStyle` with the same properties. For each property, a window takes the value of the highest scope
that sets it. From lowest to highest:

| Scope                 | How to get it                                      | Applies to                               |
| --------------------- | -------------------------------------------------- | ---------------------------------------- |
| The built-in defaults | Nothing to get                                     | Every window                             |
| Every window          | `ClientStyle::of_clients(&objects)`                | Every window, current and future         |
| A workspace           | `ClientStyle::of_workspace(&objects, "id")`        | The windows of that workspace            |
| A selection           | `where_(&query)` or `where_with(&query, priority)` | The scope's windows that match the query |
| One window            | `ClientStyle::of_client(&objects, node)`           | That window alone                        |

`where_` and `where_with` work on the style of every window, of a workspace or of a selection. `node` is the window's `id`
as a number.

How the scopes combine:

| Case                                  | Result                                                               |
| ------------------------------------- | -------------------------------------------------------------------- |
| No scope sets a property              | The window has the built-in default                                  |
| A workspace sets only `corner_radius` | The window takes its shadows and the rest from the scopes below      |
| A scope sets a list                   | Its list replaces the inherited list whole; lists are not merged     |
| Two selections set a property         | The higher `priority` wins                                           |
| Two selections of equal `priority`    | The selection that got its first style later wins                    |
| A window starts or stops matching     | It gains or loses the selection's values at once                     |
| The window closes                     | Its style still reads, `alive()` is `false`, and changes are refused |

`priority` is any finite number, `0` when `where_` makes the selection. Change it later with `set_priority`.

### Select windows with a query

A `StyleQuery` selects the windows for which every field you give holds. Every field is optional and `None` by default:

| Field                                             | Rust type             | Accepted values                  | Holds when                              |
| ------------------------------------------------- | --------------------- | -------------------------------- | --------------------------------------- |
| `id`, `app_id`, `title`                           | `Option<String>`      | Exact text; an `id` is digits    | The window's id, app id or title equals |
| `any_id`, `any_app_id`, `any_title`               | `Option<Vec<String>>` | A list of exact texts            | It equals one of them                   |
| `workspace`                                       | `Option<String>`      | A workspace id                   | The window is on that workspace         |
| `focused`, `fullscreen`, `maximised`, `minimised` | `Option<bool>`        | `true`, `false`                  | The window's state equals               |
| `x`, `y`, `width`, `height`                       | `Option<f64>`         | Logical pixels, compared exactly | The window's edge or size equals        |
| `scheme`                                          | `Option<String>`      | `dark` or `light`                | The session's colour scheme equals      |

To find the values on your system:

- `gnoblinctl window list --json` prints the `id`, `app_id` and `title` of every open window.
- `gnoblinctl workspace list` lists the workspace ids.
- `scheme` is the session's, so it selects every window at once: see
  [Style windows by the scheme](/guides/appearance#style-windows-by-the-scheme).

This plugin gives every window the shadow of the first example and takes it off `foot` windows:

```rust
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{ClientStyle, Shadow, StyleQuery};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let style = ClientStyle::of_clients(&objects)?;
    style.set_shadows(&[Shadow {
        y: 8.0,
        blur: 24.0,
        color: "#00000066".into(),
        ..Shadow::default()
    }])?;
    // foot windows get no shadow, whatever the lower scopes say.
    let foot = StyleQuery {
        app_id: Some("foot".into()),
        ..StyleQuery::default()
    };
    style.where_with(&foot, 10.0)?.set_shadows(&[])?;
    Ok(())
}
```

### Inspect and undo a scope

- `is_set(property)` says whether the scope sets a property, and `unset(property)` takes it back to inheriting.
- `reset()` takes every property of the scope back to inheriting.
- A window's `computed_style()` is its resolved style, with the scope each property came from in `origin`.

`property` is a `StyleProperty`, one value for each property: `Opacity`, `CornerRadius`, `Background`, `Borders`,
`Shadows`, `Filter` and `BackdropFilter`.

| `origin` value                        | The property comes from                   |
| ------------------------------------- | ----------------------------------------- |
| `default`                             | The built-in defaults                     |
| `global`                              | The style of every window                 |
| `workspace:<id>`                      | The style of workspace `<id>`             |
| `where({...})`                        | A selection, with its query in the braces |
| `Workspace#<id>.clients.where({...})` | A selection made from a workspace's style |
| `client`                              | The window's own style                    |

A value outside its range is refused with the path of the property, such as `Client#42.style.shadows: holds at most 8
entries, got 9`, as an `Err`. The earlier value stays.

### Edit a list in place

A list you read from a style is a copy. Change it and write it back with its `set_` method, or edit it in place through
`shadow_list()`, `border_list()`, `filter_list()` or `backdrop_filter_list()`.

- `add` appends an entry, `insert` puts one before an index and `replace` swaps one.
- `remove(index)` takes one out, `clear` empties the list and `unset` inherits it again.
- The first change to an inherited list gives the scope its own copy. Other scopes keep theirs.

### Blur what is behind a window

The compositor has no blur of its own behind a window.

- A `BlurFilter`, `SaturateFilter`, `BrightnessFilter` or `ContrastFilter` in a `backdrop_filter` is kept in the list
  but not drawn, and the window's `style_warnings` say so.
- A blur behind a window is an [effect program](/guides/shaders-and-programs#effect-programs), which is what the bundled `blur` plugin writes: see
  [Blur behind windows](/guides/blur-and-layer-rules#blur-behind-windows).

## What each renderer draws

| Effect                                                       | GLES and Vulkan                               | Software  |
| ------------------------------------------------------------ | --------------------------------------------- | --------- |
| Shadows, borders, background, corners and `filter`           | Drawn                                         | Drawn     |
| `ShaderFilter` and `ProgramFilter`                           | Drawn                                         | Not drawn |
| Any effect on a window placed in 3D (`z`, tilt, perspective) | Shadows, background, borders and corners only | Not drawn |

An effect that is not drawn stays in the window's style, and the window's `style_warnings()` lists it with the reason.

- A shadow follows the window's frame, the titlebar included. An inset shadow follows the window's own shape.
- A `filter` changes everything the window paints, its shadows and borders included, and its blur spills past the
  window's edge.
- The blur is the program of the [blur guide](/guides/blur-and-layer-rules), over the window's own picture, with one
  pass: no steps or banding on an output of scale 1 or 2. Several blurs in one `filter` add up, and grades of one kind
  multiply, up to a blur of 100 and a grade of 2.
- Corners that differ are all drawn with the largest of the four radii.
- A window draws at most 4 shaders and one program, and 16 effects in all.
- On Vulkan an outer shadow fades with the window's opacity.

## Next: mesh and perspective

[Mesh and perspective](/guides/mesh-and-perspective) bends windows and draws them in 3D.
