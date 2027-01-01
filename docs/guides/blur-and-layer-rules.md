# Blur and layer rules

Blur behind windows and a plugin's own panels, and give bars, docks and launchers a look, from `config.kdl`.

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

The capture shows `foot` with `alpha=0.7` under `[colors]` in its `foot.ini`, matched by a `rule` on `app-id-regex="^foot$"`.

![A translucent terminal over rings in the wallpaper: behind the window the rings are blurred, and outside it they are sharp](../images/gnoblin-blur-translucent-terminal.png)

The settings of the block are the defaults:

| Key         | Accepted values                                                 | Default  | Effect                                                              |
| ----------- | --------------------------------------------------------------- | -------- | ------------------------------------------------------------------- |
| `radius`    | Logical pixels, `0` to `100`                                    | `12`     | How far the blur spreads; `0` blurs nothing; lower is less strong   |
| `passes`    | `1` to `8`                                                      | `3`      | How many times the blur runs over the picture; fewer is less strong |
| `downscale` | `1`, `2`, `4`, `8`, `16` or `32`                                | `2`      | The least the picture is reduced to blur it                         |
| `noise`     | `0` to `1`                                                      | `0`      | Grain added over the blur                                           |
| `tint`      | `red`, `green`, `blue` and `alpha`, each `0` to `1`, all needed | none     | A colour laid over the blur                                         |
| `grade`     | `saturation`, `brightness` and `contrast`, each `0` to `2`      | `1` each | A gain on each; `1` is no change                                    |

The blur is a Gaussian of sigma `radius / 2 × √passes` logical pixels, the same on output scales 1 and 2 (a higher scale
softens it). It has no steps or banding; at a radius of `100` it follows the Gaussian more loosely.

The blur is made on a reduced picture. `downscale` is the least reduction (`2` is half size), and a wide blur is
reduced further: a radius of `100` works on a thirty-second of the picture.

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

| Test              | Accepted values                          | Matches when                                    |
| ----------------- | ---------------------------------------- | ----------------------------------------------- |
| `namespace`       | Text                                     | The namespace the app gave the surface is equal |
| `namespace-regex` | A regular expression                     | The namespace contains a match                  |
| `layer`           | `background`, `bottom`, `top`, `overlay` | The surface asked for that layer                |

The layers, from the bottom up:

- `background` is under the windows, and `bottom` is just above the background.
- `top` is above the windows. A fullscreen window covers it on its output, so a bar or a dock does not show over a video or
  a game. It is back when the window leaves fullscreen or another window of that output has the keyboard.
- `overlay` is above everything, fullscreen windows included.

An app's own documentation names the namespace it uses, such as `waybar` for waybar.

What a rule gives a surface while it matches:

| Key             | Accepted values             | Default | Effect                                                           |
| --------------- | --------------------------- | ------- | ---------------------------------------------------------------- |
| `blur`          | `true`, `false`             | `false` | `true` draws the [blur](#blur-behind-windows) behind the surface |
| `ignore-alpha`  | `0` to `1`                  | Not set | Blur only where the surface is more opaque than this             |
| `opacity`       | `0` to `1`                  | `1`     | How opaque the surface is drawn                                  |
| `corner-radius` | Logical pixels, `0` or more | `0`     | Rounds the surface's corners                                     |
| `no-input`      | `true`, `false`             | `false` | `true` lets the pointer through to what is under the surface     |

Without `ignore-alpha` the blur covers the whole surface. `ignore-alpha` does nothing unless `blur` is `true`.

- The blur has the look of the `blur` block's settings, and needs the `blur` plugin on.
- `ignore-alpha` keeps a bar with transparent gaps from being blurred in the gaps.
- With `no-input`, the surface's popups still take the pointer, and the keyboard is not changed.
- When several rules match a surface, the last one written decides each key it sets.

A surface keeps the layer its app asked for: a rule cannot move a bar above or below windows.

A mistake is logged with its file and line, and leaves its rule out. A saved change applies at once to every surface,
and a key no rule gives a surface any more goes back to its default.

## Blur behind a plugin's own node

A plugin that draws its own panel as a `buffer` node, or lays one out with a plain `node`, asks for the blur behind it
with tags. The bundled `blur` plugin gives the node the look of its [block](#blur-behind-windows). Copy this into a
plugin's `src/lib.rs`; the panel shows a blur behind a half-opaque grey picture:

```rust
use gnoblin::Gnoblin;
use gnoblin::tree::{Pixels, Value};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let panel = host.create_node("buffer")?;
    panel.set("x", 40.0)?;
    panel.set("y", 40.0)?;
    panel.set("width", 240.0)?;
    panel.set("height", 120.0)?;
    // One translucent pixel, stretched over the node. The blur shows through it.
    panel.set_pixels(&Pixels {
        width: 1,
        height: 1,
        rows: &[64, 64, 64, 128],
        damage: &[],
    })?;
    // `blur` asks for the blur behind the node.
    panel.set("tags", Value::Texts(vec!["blur".to_owned()]))?;
    panel.insert_into(&host.root()?, None)?;
    Ok(())
}
```

The tags a node can carry:

| Tag                   | Accepted values     | Effect                                                                       |
| --------------------- | ------------------- | ---------------------------------------------------------------------------- |
| `blur`                | Present or not      | Draws the blur behind the node                                               |
| `blur-ignore-alpha=A` | `A` from `0` to `1` | With `blur`, blurs only where the node's own pixels are more opaque than `A` |

- The tags work on a `buffer` or a `node` that a plugin made, and on a layer surface. A window is blurred by a `rule` or
  by the region its client asks for.
- The blur follows the `blur` block: its radius, passes, downscale, noise, tint and grade. A radius of `0` blurs nothing,
  and a saved change applies to the node at once. A `rule` names windows, so it does not reach a node.
- Taking the tag away takes the blur away. A node that has no tag keeps its own `effects`.
- While the tag is on, the blur is the node's only effect: the plugin sets the node's `effects`, and replaces what any
  other plugin wrote there. A node that also needs a shadow or a border
  [writes its own list](#blur-behind-a-card-with-its-own-shadow-and-border).
- The `blur` plugin must be on. The GLES and Vulkan renderers draw the blur. The software renderer does not draw it, and
  names `program: unsupported-by-renderer` in the node's `skipped`.

## Blur behind a card with its own shadow and border

The tags give a node the blur and nothing else, and the blur is then its only effect. A node that also has a shadow, a
background or a border (a card, a popup) writes its own `effects` and puts the blur in the list itself.

The blur is `gnoblin::blur`. The `blur` plugin and the blur of a window's `filter` draw the same program, so the blur
is the same whoever asks.

```rust
use gnoblin::blur::{self, Settings};
use gnoblin::tree::{Effect, EffectKind, Node};

/// A card: a shadow, a blur of the picture behind it, a translucent fill and a border, in the order they paint.
fn give_card_its_look(card: &Node) -> gnoblin::Result<()> {
    let mut shadow = Effect::new(EffectKind::Shadow);
    shadow.blur_radius = 24.0;
    let mut fill = Effect::new(EffectKind::Background);
    fill.colour = "#20202090".to_owned();
    let mut border = Effect::new(EffectKind::Border);
    border.width = 1.0;
    border.colour = "#ffffff30".to_owned();

    let mut effects = vec![shadow];
    // `None` when the radius is 0: nothing is blurred.
    let settings = Settings {
        radius: 16.0,
        ..Settings::default()
    };
    effects.extend(blur::plan(&settings).as_ref().map(Effect::blur));
    effects.extend([fill, border]);
    card.set_effects(&effects)?;
    Ok(())
}
```

`blur::Settings` takes the keys of the [`blur` block](#blur-behind-windows) as fields, with the same ranges and defaults.
A value out of range is brought into range, and a `downscale` that is not in the list becomes the largest value of the
list below it. `Settings::default()` holds the defaults:

| Field        | Type       | Accepted values                             | Default    | Effect                                            |
| ------------ | ---------- | ------------------------------------------- | ---------- | ------------------------------------------------- |
| `radius`     | `f64`      | `0` to `100` logical pixels                 | `12.0`     | How far the blur spreads; `0` blurs nothing       |
| `passes`     | `u32`      | `1` to `8`                                  | `3`        | How many times the sweeps run over the picture    |
| `downscale`  | `u32`      | `1`, `2`, `4`, `8`, `16` or `32`            | `2`        | The least the picture is reduced to blur it       |
| `noise`      | `f64`      | `0` to `1`                                  | `0.0`      | Grain added over the blur                         |
| `tint`       | `[f64; 4]` | red, green, blue and alpha, each `0` to `1` | `[0.0; 4]` | A colour laid over the blur; alpha `0` is no tint |
| `saturation` | `f64`      | `0` to `2`                                  | `1.0`      | Gain on saturation; `0` is grey, `1` is no change |
| `brightness` | `f64`      | `0` to `2`                                  | `1.0`      | Gain on brightness; `1` is no change              |
| `contrast`   | `f64`      | `0` to `2`                                  | `1.0`      | Gain on contrast about mid grey; `1` is no change |

- `blur::plan` returns the passes the compositor runs, or `None` for a radius of `0`, which blurs nothing.
- `Effect::blur` writes the passes as the node's `program` effect.
- A change takes effect when `set_effects` writes the list: build the list again with the new settings and write it.
- The blur is the node's glass: drawn under its `background`, `inset` shadows and content, and cut to its corners.
- The settings are the card's own and do not follow the `blur` block, so the `blur` plugin need not be on.
- The same limits as any `program` hold: the GLES and Vulkan renderers draw it, the software renderer does not and names
  `program: unsupported-by-renderer` in `skipped`, and the compositor refuses the whole list when `compositor.user-shaders` is
  off. Read `seat.effect_kinds` to leave the blur out where it would not be drawn.

## Next: animations

[Animations](/guides/animations) moves a window from one state to the next over time.
