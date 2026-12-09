# Safe areas

Gnoblin takes nothing off a monitor and holds no window inside it. A maximised window fills the whole monitor, even under a
bar, and a window can be dragged anywhere. The bundled `safe-areas` plugin changes that: it works out how much of each
monitor windows may use, and keeps windows inside it. It is off until `config.kdl` has a `safe-areas` section.

```kdl
// ~/.config/gnoblin/config.kdl
safe-areas {
    // Take off the strips that layer-shell bars reserve.
    layer-shell true
    // Take off the room that plugins reserve for their own bars.
    bar-insets true
    // Room to keep free on top of that, in logical pixels.
    margin top=0 right=0 bottom=0 left=0
    // The ways a window is kept inside the area.
    keep-inside {
        drag true
        keyboard true
        new-windows true
        area-change true
        output-removed true
    }
    // Every key above, for one monitor, by connector name.
    output "DP-1" {
        margin top=8
        layer-shell false
    }
}
```

`safe-areas true` turns the plugin on with these defaults, and `safe-areas false` turns it off. A key that is wrong is
logged with its file and line, and keeps its default.

## Settings

| Setting         | Accepted values                               | Default |
| --------------- | --------------------------------------------- | ------- |
| `layer-shell`   | `true`, `false`                               | `true`  |
| `bar-insets`    | `true`, `false`                               | `true`  |
| `margin`        | `top`, `right`, `bottom`, `left` in pixels    | all `0` |
| `keep-inside`   | `true`, `false`, or a block of the keys below | all on  |
| `output "NAME"` | a block of the four settings above            | none    |

- `layer-shell` takes off the strips that the layer surfaces of a monitor reserve with an exclusive zone, as a bar does.
  With `false`, a bar covers the windows under it.
- `bar-insets` takes off the room that a plugin gives its own bars with `desks.set_insets`.
- `margin` keeps more room free on each side. A side you leave out is `0`, and a side takes a number of 0 or more.
- `keep-inside true` and `keep-inside false` switch every way below on or off together.
- An `output` block overrides the settings it writes for the monitor with that connector name. The other settings keep
  the values written outside it, and a `margin` in an `output` block replaces the whole margin. `gnoblinctl output list`
  prints the connector names.

### Keeping windows inside

The whole frame of a window, titlebar included, stays inside the area. Each key of `keep-inside` is one way a window gets
outside it, and each takes `true` or `false`:

| Key              | Default | What it does when on                                                                                                           |
| ---------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `drag`           | `true`  | A drag on a titlebar, a `Super` drag and a drag that a window's own request starts are held as they happen                     |
| `keyboard`       | `true`  | The keyboard move mode (`Alt+F7`) is held as it happens                                                                        |
| `new-windows`    | `true`  | A window that opens outside is moved in, and made smaller when it is larger than the area                                      |
| `area-change`    | `true`  | The floating windows of a monitor are fitted again when its area changes, for example when a bar appears or the margin changes |
| `output-removed` | `true`  | The windows of an unplugged monitor are fitted to a monitor that remains                                                       |

A resize is not held inside the area. Maximised, snapped and tiled windows follow the area by themselves, and a
fullscreen window covers the whole monitor.

## What the area changes

The area is the monitor less the layer-shell strips, the room of the plugins' own bars and the margin, and at least one
pixel is left. These read it:

- New windows are placed in it, and a new window's first size is bounded by it.
- A maximised window fills it, and a window snapped to a half or a quarter tiles to that part of it.
- A window dropped at a screen edge snaps to the area's edges.
- Tiling layouts, [window rules](/guides/window-rules) that give a size or a position, and the centring of
  [window keys](/guides/window-management#window-keys) lay out in it.

Layer surfaces keep the place their programs asked for: the plugin does not move them. With the plugin off, the area is
the whole monitor and no window is held inside it.

## For plugin authors

The plugin is made of three facts of a monitor's tree node and one function:

- `area` is what the plugin writes for each monitor: x, y, width and height. Empty is the whole monitor. Another plugin
  can write it instead of this one.
- `reserved` is the strips of the monitor's layer surfaces: top, right, bottom and left, summed.
- `bar_insets` is the room of a plugin's own bars: top and bottom. `desks.set_insets` writes it.
- The `move_limit` function of [WindowState](/reference/std/window-state) is where the plugin limits a move as it
  happens. It is told whether the move is a `drag` or a `keyboard` move.

## Next: window management

[Window management](/guides/window-management) has the focus, raising and titlebar settings.
