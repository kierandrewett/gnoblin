# Safe areas

The bundled `safe-areas` plugin keeps windows clear of your bars and docks. It works out the part of each monitor that
windows may use, the area, and holds windows inside it. Without it, a maximised window fills the whole monitor, under
any bar, and a window can be dragged anywhere.

The plugin is off until `config.kdl` has a `safe-areas` section. This turns it on and keeps 8 pixels free on every side,
beyond what the bars reserve:

```kdl
// ~/.config/gnoblin/config.kdl
safe-areas {
    // Room kept free on top of what bars reserve, in logical pixels.
    margin top=8 right=8 bottom=8 left=8
}
```

Saving `config.kdl` applies a change at once: windows that are maximised or snapped resize to the new area. A key with a
mistake is logged with its file and line, and keeps its default.

![A maximised terminal between a top bar 6 pixels off the edge and a dock, with an 8-pixel margin on every side](../images/gnoblin-safe-areas-margin.png)

Here the top bar is a Waybar 32 pixels high with a 6-pixel margin, so it reserves 38 pixels at the top. The dock reserves
its height and its own margin at the bottom. The maximised window fills what is left, less the 8-pixel margin.

## Settings

| Setting         | Accepted values                                  | Default | Meaning                                         |
| --------------- | ------------------------------------------------ | ------- | ----------------------------------------------- |
| `margin`        | `top=`, `right=`, `bottom=`, `left=`: numbers ≥0 | all `0` | Extra room kept free on each side               |
| `keep-inside`   | `true`, `false`, or a block of the keys below    | all on  | Which ways of leaving the area are stopped      |
| `output "NAME"` | a block with `margin` and `keep-inside`          | none    | The settings for one monitor, by connector name |

- **`margin`** takes logical pixels, so it scales with the monitor. A side you leave out is `0`. Fractions such as
  `4.5` are accepted.
- **`keep-inside true`** and **`keep-inside false`** switch every key of the block below on or off together.
- **`output "NAME"`** takes a connector name such as `DP-1` or `eDP-1`. Run `gnoblinctl output list` to see the names.
  Settings the block leaves out keep the values written outside it. A `margin` in the block replaces the whole margin,
  sides left out included.
- **`safe-areas true`** turns the plugin on with every default, and **`safe-areas false`** turns it off.

The strips that bars reserve are always taken off the area; no setting turns that off. A layer-shell bar, such as Waybar,
reserves its exclusive zone plus its margin on the edge it is anchored to.

This example gives the laptop panel a larger top margin and lets windows on it be dragged anywhere, while new windows
are still moved inside:

```kdl
safe-areas {
    margin top=8 right=8 bottom=8 left=8
    output "eDP-1" {
        // Replaces the whole margin: the other sides are 0 here.
        margin top=16
        keep-inside {
            drag false
            keyboard false
        }
    }
}
```

### Keeping windows inside

The whole frame of a window, titlebar included, stays inside the area. Each key of `keep-inside` is one way a window
gets outside it. Each takes `true` or `false`, and each is `true` by default:

| Key              | When it is on                                                                          |
| ---------------- | -------------------------------------------------------------------------------------- |
| `drag`           | Titlebar drags, `Super` drags and drags a window starts itself stop at the area's edge |
| `keyboard`       | The keyboard move mode (`Alt+F7`) stops at the area's edge                             |
| `new-windows`    | A window that opens outside is moved in, and made smaller when larger than the area    |
| `area-change`    | Floating windows are fitted again when the area changes, such as when a bar appears    |
| `output-removed` | The windows of an unplugged monitor are fitted to a monitor that remains               |

A window that one of these made smaller remembers its own size. Until you move or resize it, the next fit starts from that
size, so a monitor that shrinks and grows again gives the window back the size and place it had.

A resize is not held inside the area. Maximised, snapped and tiled windows follow the area by themselves, and a
fullscreen window covers the whole monitor.

## What the area changes

The area is the monitor less what bars reserve along its edges and less the margin. At least one pixel is always left.
These use it:

- New windows are placed in it, and a new window's first size is limited to it.
- A maximised window fills it, and a window snapped to a half or a quarter takes that part of it.
- A window dropped at a screen edge snaps to the area's edges.
- Tiling layouts, [window rules](/guides/window-rules) that give a size or a position, and the centring of
  [window keys](/guides/window-management#window-keys) lay out in it.

Bars, docks and other layer surfaces stay where their programs put them: the plugin does not move them. With the plugin
off, the area is the whole monitor and no window is held inside it.

## For plugin authors

The plugin reads and writes two properties of a monitor's tree node, and uses one function:

- `area` is what the plugin writes for each monitor: x, y, width and height. Empty is the whole monitor. Another plugin
  can write it instead of this one.
- `reserved` is what is reserved along the monitor's edges: top, right, bottom and left, summed over every layer surface
  and every plugin's bars. A plugin reserves with `desks.reserve`, and gives its strips back when it stops.
- The `move_limit` function of [WindowState](/reference/std/window-state) is where the plugin limits a move as it
  happens. It is told whether the move is a `drag` or a `keyboard` move.

## Next: window management

[Window management](/guides/window-management) has the focus, raising and titlebar settings.
