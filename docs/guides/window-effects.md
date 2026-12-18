# Window effects

A window's opacity, corners, shadows, borders, filters and shaders come from its style. A
[plugin](/write-a-plugin) sets the style on every window, on a workspace, on the windows a
query selects, or on one window. A property you do not set is inherited from the scope below.

The bundled plugins draw windows with the stock style, and `config.kdl` has no style settings.

## Set an effect

This plugin puts a shadow on every window, current and future. It is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin)
shows how to build it and load it into your session:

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

![Two terminals, each with a soft shadow below and around it, over a pale gradient](../images/gnoblin-window-shadows.png)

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

| Type                                                   | Field                                                  | Accepted values                | Default     | Effect                                                                          |
| ------------------------------------------------------ | ------------------------------------------------------ | ------------------------------ | ----------- | ------------------------------------------------------------------------------- |
| `Shadow`                                               | `x`, `y`                                               | Pixels                         | `0`         | Offsets the shadow                                                              |
| `Shadow`                                               | `blur`                                                 | `0` to `100`                   | `12`        | Softens the edge                                                                |
| `Shadow`                                               | `spread`                                               | `-100` to `100`                | `0`         | Grows or shrinks the shadow                                                     |
| `Shadow`                                               | `color`                                                | A colour                       | `#00000080` | The shadow's colour                                                             |
| `Shadow`                                               | `inset`                                                | `true`, `false`                | `false`     | `true` lays it inside the window's edge                                         |
| `Border`                                               | `width`                                                | Pixels, at least `0`           | `1`         | The stroke's thickness                                                          |
| `Border`                                               | `color`                                                | A colour                       | `#ffffff`   | The stroke's colour                                                             |
| `Border`                                               | `offset`                                               | Pixels from the edge           | `0`         | Different offsets make concentric rings                                         |
| `Border`                                               | `inset`                                                | `true`, `false`                | `false`     | `true` draws it inside the edge                                                 |
| `CornerRadius`                                         | `all`                                                  | Pixels, at least `0`           | `0`         | One radius for every corner                                                     |
| `CornerRadius`                                         | `top_left`, `top_right`, `bottom_right`, `bottom_left` | Pixels, at least `0`           | `0`         | One radius for each corner; give all four                                       |
| `BlurFilter`                                           | `radius`                                               | `0` to `100`                   | `12`        | How far the blur spreads                                                        |
| `SaturateFilter`, `BrightnessFilter`, `ContrastFilter` | `amount`                                               | `0` to `2`                     | `1`         | `1` is no change                                                                |
| `ShaderFilter`                                         | `source`, `params`                                     | WGSL text, and up to 8 numbers | required    | Runs a [shader of your own](/guides/shaders-and-programs#write-your-own-shader) |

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

A `StyleQuery` selects the windows for which every field you give holds. Every field is optional:

| Field                                             | Accepted values | Holds when                              |
| ------------------------------------------------- | --------------- | --------------------------------------- |
| `id`, `app_id`, `title`                           | Text            | The window's id, app id or title equals |
| `any_id`, `any_app_id`, `any_title`               | A list of text  | It equals one of them                   |
| `workspace`                                       | A workspace id  | The window is on that workspace         |
| `focused`, `fullscreen`, `maximised`, `minimised` | `true`, `false` | The window's state equals               |
| `x`, `y`, `width`, `height`                       | Logical pixels  | The window's edge or size equals        |
| `scheme`                                          | `dark`, `light` | The session's colour scheme equals      |

`scheme` is the session's, so it selects every window at once: see
[Style windows by the scheme](/guides/appearance#style-windows-by-the-scheme).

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
- A blur behind a window is an [effect program](/guides/shaders-and-programs#effect-programs), which is what the bundled `blur` plugin writes: see
  [Blur behind windows](/guides/blur-and-layer-rules#blur-behind-windows).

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

## Next: mesh and perspective

[Mesh and perspective](/guides/mesh-and-perspective) bends windows and draws them in 3D.
