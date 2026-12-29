# Window management

The block of the bundled `window-state` plugin in [config.kdl](/guides/configuration-files) sets:

- how windows take the keyboard [focus](#focus)
- when they come to the front ([raising](#raising))
- what a [click on a titlebar](#titlebar-clicks) does
- how a [drag](#dragging) behaves
- how a window [maximises](#maximise)

Saving the file applies it at once.

How long Gnoblin waits for an app that does not answer is the `window-management` section's; see
[Unresponsive windows](#unresponsive-windows).

This example writes every setting with its default, except for the two lines marked as changes:

```kdl
// ~/.config/gnoblin/config.kdl
window-state {
    // Focus
    focus-mode "hover"                  // changed: focus follows the pointer
    focus-new-windows "prevent"
    focus-change-on-pointer-rest false

    // Raising
    raise-on-click true
    auto-raise false
    auto-raise-delay 500

    // Titlebar clicks
    action-double-click-titlebar "toggle-maximize"
    action-middle-click-titlebar "lower"
    action-right-click-titlebar "menu"

    // Dragging
    edge-tiling true

    // Maximise
    maximize-motion false
    maximize-duration 250               // milliseconds
    maximize-easing "ease-out-cubic"
    minimize-duration 250               // milliseconds; follows maximize-duration when left out
    minimize-easing "ease-out-cubic"    // follows maximize-easing when left out
}

window-management {
    check-alive-timeout 10000           // changed: wait 10 seconds before the alert
}
```

A value that is wrong is logged with its file and line, and that setting keeps its default.

With `window-state false` the plugin is off: windows take no focus by policy, their requests are not answered, and the
settings keep their defaults for the plugins that read them.

## Focus

| Setting                        | Accepted values                  | Default   |
| ------------------------------ | -------------------------------- | --------- |
| `focus-mode`                   | `click`, `hover`, `hover-strict` | `click`   |
| `focus-new-windows`            | `allow`, `prevent`               | `prevent` |
| `focus-change-on-pointer-rest` | `true`, `false`                  | `false`   |

`focus-mode` says when the pointer moves the keyboard focus:

- `click`: only a click on a window focuses it.
- `hover`: the window the pointer enters takes the focus, and keeps it when the pointer leaves for the desktop.
- `hover-strict`: the window the pointer enters takes the focus, and leaving it for the desktop clears the focus.

`focus-new-windows` says whether a new window, or one that asks to be activated, may take the focus:

- `allow`: an activation request that follows your recent activity in that app takes the focus.
- `prevent`: a window from an app that does not have the focus opens without taking it, and is marked as wanting attention.

With `focus-change-on-pointer-rest true`, a `hover` or `hover-strict` focus change waits until the pointer rests over the
window for a fifth of a second, so a pointer passing over windows does not change the focus.

## Raising

| Setting            | Accepted values             | Default |
| ------------------ | --------------------------- | ------- |
| `raise-on-click`   | `true`, `false`             | `true`  |
| `auto-raise`       | `true`, `false`             | `false` |
| `auto-raise-delay` | `0` to `10000` milliseconds | `500`   |

- `raise-on-click` brings a window to the front when you click it. With `false`, a click focuses the window and leaves the
  stacking alone.
- `auto-raise` brings the focused window to the front `auto-raise-delay` milliseconds after it takes the focus. It is for
  `hover` focus, where the focus changes without a click.

A new window that opens with the focus also opens in front of the other windows, whatever these settings say. A new window
that opens without the focus keeps its place.

## Titlebar clicks

| Setting                        | Accepted values | Default           |
| ------------------------------ | --------------- | ----------------- |
| `action-double-click-titlebar` | An action below | `toggle-maximize` |
| `action-middle-click-titlebar` | An action below | `lower`           |
| `action-right-click-titlebar`  | An action below | `menu`            |

Each takes one of these:

- `toggle-maximize`: maximise the window, or restore it.
- `toggle-maximize-horizontally`, `toggle-maximize-vertically`: maximise it in one direction only, or restore it.
- `minimize`: minimise the window.
- `lower`: send the window behind the others.
- `menu`: open the [window menu](/guides/window-menu).
- `none`: do nothing.

These apply to the titlebars a plugin draws, such as those of the `window-frames` plugin, and to a GTK app's own titlebar,
which hands its clicks to Gnoblin. Any other window that draws its own titlebar decides for itself.

## Dragging

| Setting       | Accepted values | Default |
| ------------- | --------------- | ------- |
| `edge-tiling` | `true`, `false` | `true`  |

- `edge-tiling` snaps a window you drop on a screen edge; see [Snap to a screen edge](#snap-to-a-screen-edge). With
  `false`, a dropped window stays where you let it go.

A dragged window goes wherever the pointer takes it, under a bar or partly off the screen. To hold windows inside the
monitor and clear of bars, turn on the [safe-areas](/guides/safe-areas) plugin.

## Maximise

A maximised window fills the work area: the monitor, less the bars and docks when the [safe-areas](/guides/safe-areas)
plugin is on. A window whose app asks for it to open maximised opens that way.

| Setting             | Accepted values                                              | Default          |
| ------------------- | ------------------------------------------------------------ | ---------------- |
| `maximize-motion`   | `true`, `false`                                              | `false`          |
| `maximize-duration` | milliseconds, 1 to 10000                                     | `250`            |
| `maximize-easing`   | `linear`, `ease-out-quad`, `ease-out-cubic`, `ease-out-expo` | `ease-out-cubic` |

With `maximize-motion true`, a window you maximise grows from where it is until it fills the work area, over
`maximize-duration`. A window you restore shrinks back to the size and place it had. With `false`, the window jumps to its
new size.

`maximize-duration` is how long the whole motion takes, and `maximize-easing` is how its progress follows the time. A
duration outside 1 to 10000 is refused, whoever sets it: in `config.kdl` the key keeps its default and the mistake is
logged with its line.

How far along the window is, by easing:

- `ease-out-quad`: 36% of the way after a fifth of the time, 75% after half of it.
- `ease-out-cubic`: 49% after a fifth, 88% after half.
- `ease-out-expo`: nearly there after a third of the time.
- `linear`: one speed throughout.

Whichever the easing:

- The motion plays however you maximise or restore the window: the titlebar button or a double click, the window menu,
  a key, or the app itself.
- The compositor draws the motion itself, one frame at a time, so it follows the curve however slowly the app redraws.
  The app is told the final size at once and shows its old picture, stretched to the window, until it has drawn the new
  size; then the new picture fades in over the old one.
- The frame of the `window-frames` plugin, and any other node a plugin pins to the window's edges, stays at the
  window's edges in every frame of the motion.
- Maximise or restore again before the motion ends, and the window turns round from the rectangle it shows, with no
  jump. The same holds for a drag that starts in the middle of the motion.
- A maximised window that you drag away by its titlebar, or with `Super`, gets its size back at once, under the
  pointer.
<<<<<<< ours
- Snapping plays it too: a window you drop on an edge, snap with a key, or that a plugin snaps to a zone or a region grows
  or shrinks from where it is to its tile. Fullscreen does not play it.
=======
- Snapping a window to a zone of the work area, and taking it out of the zone, play the same motion. Fullscreen does
  not.
>>>>>>> theirs
- With `reduced-motion true` in the [appearance](/guides/appearance) block, the window jumps.

### Restore a window that opened too big

A window that would cover more than 80% of the work area, such as one that opened too big for the monitor, would still
look maximised when you restore it. It comes back smaller with its shape kept, so you can see it is restored and
move it:

- Wider than tall, it is 89% as wide as the work area (89% of each side is 80% of the area). Otherwise it is 89% as
  tall.
- The other side keeps the window's shape, but neither side is longer than the work area's.
- The window is never smaller than the app allows.
- Its top-left corner stays where it was, moved into the work area if it would be outside.

![Files restored from maximised: smaller than the work area and the same shape, with the top bar and the dock around it](../images/gnoblin-restore-too-big.png)

_Files opened at 1236 by 690 pixels, more than 80% of the work area. After a maximise and a restore it is 1145 by 639,
with its top-left corner where it was._

## Minimise and restore

With `maximize-motion true`, a window you minimise shrinks and fades toward a point, and is minimised when it gets there.
A window you restore grows back from that point. The motion has settings of its own; a key left out follows the
matching [Maximise](#maximise) setting.

| Setting             | Accepted values                                              | Default                          |
| ------------------- | ------------------------------------------------------------ | -------------------------------- |
| `minimize-duration` | milliseconds, 1 to 10000                                     | the value of `maximize-duration` |
| `minimize-easing`   | `linear`, `ease-out-quad`, `ease-out-cubic`, `ease-out-expo` | the value of `maximize-easing`   |

While the window shrinks it is drawn and shown: `minimised` is still false and its `minimising` is true. Minimise or
restore again before the motion ends, and the window turns round from the look it has on screen.

The point is the window's `minimise_target`, which a plugin writes:

- It is a list of four numbers, `x`, `y`, `width` and `height` in the plane of the output, in pixels. The default is an
  empty list.
- A dock sets it to where the window's item is. Any plugin may write it.
- A list of another length, a number that is not finite, or a width or height that is not above 0 is refused with
  `bad-value`.
- A window with an empty target shrinks toward the bottom centre of its output.
- With `maximize-motion false`, or with `reduced-motion true` in the [appearance](/guides/appearance) block, the window
  is minimised or restored at once.

## Move and resize windows

The [bundled plugins](/plugins#bundled-plugins) give every window these controls:

| Input                       | What it does                                                 | Plugin          |
| --------------------------- | ------------------------------------------------------------ | --------------- |
| A left drag on a titlebar   | Moves the window                                             | `window-frames` |
| A drag on an edge or corner | Resizes the window from there                                | `window-frames` |
| `Super` and a left drag     | Moves the window under the pointer                           | `pointer-drags` |
| `Super` and a right drag    | Resizes the window under the pointer from the nearest corner | `pointer-drags` |
| `Alt+F7`                    | Moves the focused window with the arrow keys                 | `window-menu`   |
| `Alt+F8`                    | Resizes the focused window with the arrow keys               | `window-menu`   |
| `Super+Shift+H`             | Brings back the last-opened minimised window, focused        | `window-state`  |

With none of these plugins running, no drag and no request from the window itself moves or resizes it: the window stays
where it is and keeps its size.

A window that draws its own titlebar and borders, as GTK apps and many X11 apps do, asks to be moved or resized when you
drag them. It is resized from the border it names.

During that drag the pointer shows the theme's `grabbing` cursor for a move, or the resize cursor of the dragged border.
When you let go, the window under the pointer sets its own cursor again.

A maximised or snapped window that you drag away gets back the size it had before, under the pointer. This works with
the titlebar `window-frames` draws, with `Super`, and with the title bar an app draws itself, such as a GTK app's header
bar.

### Grab an edge from further out

The `window-frames` block sets how far outside a window's edges and corners a press still starts a resize. Saving the
file moves the handles of every open window at once.

```kdl
// ~/.config/gnoblin/config.kdl
window-frames {
    resize-reach 12 // grab an edge up to 12 pixels outside the window
}
```

| Key            | Accepted values             | Default | Effect                                                        |
| -------------- | --------------------------- | ------- | ------------------------------------------------------------- |
| `resize-reach` | A whole number from 1 to 64 | `20`    | How far outside the window a press resizes, in logical pixels |

![The diagonal resize cursor on the desktop just beyond the bottom-right corner of a terminal's frame](../images/gnoblin-resize-reach.png)

_The pointer is 12 pixels beyond the corner, inside the default reach of 20._

A value outside that range is reported in the log with its line, and the reach stays at 20.

The handles belong to the frames the plugin draws, so a window that draws its own frame, such as a GTK app, decides where
its edges are.

A handle gives way to other windows where it lies outside its own window:

- Over the content or the titlebar of a window beside it, a click goes to that window, whichever is in front.
- Over the desktop, a wallpaper or a panel, a press starts a resize.

The plugin asks for this with the node property `yield_to_windows`; see
[Draw your own window frames](/recipes/window-frame#what-a-frame-plugin-does).

### Terminals and other windows that size in steps

A terminal draws whole character cells, so it takes the largest size in cells that fits the size it is given. The
window always has the size the app drew, and its titlebar and borders follow it:

- A resize holds the edge or corner opposite the one you drag where it is. The window grows or shrinks a cell at a time
  and does not move while the pointer stays within one cell.
- An X11 app that states its cell size and its least and most size, as `xterm` does, is resized in whole cells between
  those sizes. The least and most size a Wayland app states also stop a resize.
- A snapped, tiled or maximised window is told to fill its space, so a terminal pads its last cell instead of leaving a
  gap.

A plugin that resizes windows itself gets the same hold by naming the edges it moves in the window's `resize_edges`
while the resize runs, and clearing it when the resize ends. Gnoblin keeps the opposite edge where the plugin last put
it, whatever size the app draws.

### Move and resize with the keyboard

`Alt+F7` and `Alt+F8`, and the window menu's Move and Resize, put the focused window in a keyboard mode:

- The arrow keys move the window by 16 pixels, or grow and shrink it for `Alt+F8`. A window that sizes in steps
  changes by the whole number of steps nearest 16 pixels.
- Return keeps the new place or size, and Escape puts the window back.
- A window that is maximised, fullscreen or tiled is left alone.

[Window menu](/guides/window-menu#move-and-resize) has the details.

### Modal dialogs move with their parent

A dialog that blocks its parent (an app's Properties or Open window, a Wayland `xdg_dialog_v1` modal or an X11 window
with `_NET_WM_STATE_MODAL`) stays attached to it:

- Moving the dialog moves its parent by the same distance, whether you drag it, drag it with `Super`, or use `Alt+F7`.
- Moving the parent moves its dialogs.
- Dropping the dialog at a screen edge does not tile it.
- A parent that is maximised, fullscreen or tiled holds its dialog where it is: the dialog is not moved.

A dialog that is not modal moves on its own.

### Minimised windows

A minimised window is hidden completely. With no taskbar, `Super+Shift+H` is the way back: each press brings back, and
focuses, the last-opened window that is still minimised.

### Snap to a screen edge

With `edge-tiling true`, the default, a window you drag by its titlebar or with `Super` snaps when the pointer is within
4 pixels of an edge of the work area at release:

| Drop on        | Result                         |
| -------------- | ------------------------------ |
| The left edge  | The left half of the work area |
| The right edge | The right half                 |
| The top edge   | The whole work area            |

- At a corner, the left or right edge wins over the top.
- Minimum sizes still apply.
- Fullscreen and fixed-size windows are not snapped.

A snapped window:

- is told that its edges on the work area are tiled, so a terminal fills the zone instead of leaving a gap
- keeps its resize handles
- gets its size back when you drag it away
- grows or shrinks to its tile over the motion of a [maximise](#maximise) when `maximize-motion` is `true`

### Snap from a plugin

A plugin that shows where a drop will tile, or tiles to a part of the work area of its own, uses two things:

- `window_state.move_started`, `move_updated` and `move_ended` tell every plugin that holds the service of each move of a
  window, whatever started it. Each carries the window and the pointer. `move_ended` says whether the window was dropped
  or the drag was cancelled.
- `client_state.snap_to_region` tiles a window to a share of the work area, drawn in by a room on each side. The window
  tiles to the same share when the work area changes.

With `edge-tiling false` a drop tiles nothing by itself, so only the plugin tiles.

## Window keys

The `window-state` plugin exports functions for the window that has the keyboard. It binds no keys for them: give each
one a key in the [shortcuts](/guides/shortcuts) block with `call`. This block binds them as Wayfire does by default:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    close binding="Super+q" call="window-state::close"
    close-alt binding="Alt+F4" call="window-state::close"
    fullscreen binding="Super+f" call="window-state::fullscreen"
    maximise binding="Super+Up" call="window-state::maximise"
    restore binding="Super+Down" call="window-state::restore"
    minimise binding="Super+h" call="window-state::minimise"
    above binding="Super+a" call="window-state::keep-above"
    sticky binding="Super+s" call="window-state::sticky"
    centre binding="Super+c" call="window-state::centre"
    snap-left binding="Super+Left" call="window-state::snap left"
    snap-right binding="Super+Right" call="window-state::snap right"
}
```

A `call` property is one string: the function's name, then its arguments, split as a `command` property is.

| Function                   | What it does to the window that has the keyboard                                       |
| -------------------------- | -------------------------------------------------------------------------------------- |
| `window-state::close`      | Asks it to close, as its close button does                                             |
| `window-state::maximise`   | Maximises it, or gives a maximised window its size back                                |
| `window-state::fullscreen` | Makes it fullscreen, or takes a fullscreen window back to its place                    |
| `window-state::minimise`   | Hides it; `Super+Shift+H` brings it back                                               |
| `window-state::keep-above` | Keeps it above the other windows of its workspace, or stops, as the window menu's item |
| `window-state::sticky`     | Takes it along when its monitor shows another workspace, or stops                      |
| `window-state::snap ZONE`  | Tiles it to a part of its monitor's work area; see the zones below                     |
| `window-state::restore`    | Leaves fullscreen, else leaves maximised, else takes it out of its snap zone           |
| `window-state::centre`     | Floats it in the middle of its monitor's work area, at the size it has                 |

`window-state::sticky` also works on a window that a [window rule](/guides/window-rules) makes sticky: the key turns
it off, and pressed again turns it back on. What you choose with the key wins over the rule until the window closes.

`window-state::sticky-rule WINDOW true|false` is the call the `window-rules` plugin makes for a rule's `sticky`. It
takes a window id, not the window that has the keyboard.

Each function answers what it did, such as `maximised` or `restored`. With no window holding the keyboard it does
nothing and answers `no window has the keyboard`.

To try one from a terminal, run `gnoblinctl plugin call window-state::snap left`.

### Snap zones

The zones of `window-state::snap`:

| Zone                          | Part of the work area                   |
| ----------------------------- | --------------------------------------- |
| `left`, `right`               | The left or right half                  |
| `top`, `bottom`               | The top or bottom half                  |
| `top-left`, `top-right`       | The top-left or top-right quarter       |
| `bottom-left`, `bottom-right` | The bottom-left or bottom-right quarter |
| `full`                        | The whole work area                     |

![A terminal, Text Editor, Firefox and GTK Demo snapped into the four quarters of the work area, between the top bar and the dock](../images/gnoblin-snap-quarters.png)

A snapped window gets its size back with `window-state::restore`.

These keys give the number pad the grid of Wayfire's `grid` plugin:

```kdl
// ~/.config/gnoblin/config.kdl
shortcuts {
    grid-7 binding="Control+Alt+KP_Home" call="window-state::snap top-left"
    grid-8 binding="Control+Alt+KP_Up" call="window-state::snap top"
    grid-9 binding="Control+Alt+KP_Prior" call="window-state::snap top-right"
    grid-4 binding="Control+Alt+KP_Left" call="window-state::snap left"
    grid-5 binding="Control+Alt+KP_Begin" call="window-state::snap full"
    grid-6 binding="Control+Alt+KP_Right" call="window-state::snap right"
    grid-1 binding="Control+Alt+KP_End" call="window-state::snap bottom-left"
    grid-2 binding="Control+Alt+KP_Down" call="window-state::snap bottom"
    grid-3 binding="Control+Alt+KP_Next" call="window-state::snap bottom-right"
    grid-0 binding="Control+Alt+KP_Insert" call="window-state::restore"
}
```

## Unresponsive windows

The `window-management` section of `config.kdl` has one setting:

```kdl
window-management {
    check-alive-timeout 5000
}
```

| Setting               | Accepted values                  | Default |
| --------------------- | -------------------------------- | ------- |
| `check-alive-timeout` | `0` to `4294967295` milliseconds | `5000`  |

Gnoblin pings a window's app. An app that does not answer within `check-alive-timeout` milliseconds is not responding,
and the `alerts` plugin shows the alert with Wait and Force quit; see
[Window menu](/guides/window-menu#the-not-responding-alert).

With `check-alive-timeout 0`, Gnoblin sends no pings, so no app is marked as not responding.

Saving `config.kdl` applies a new timeout at once.

## Next: the window menu

[Window menu](/guides/window-menu) covers the menu a right click on a titlebar opens.
