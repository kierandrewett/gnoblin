# Window management

The `window-management` section of [config.kdl](/guides/configuration-files) sets how windows take the keyboard focus, when
they come to the front, what a click on a titlebar does and how a drag behaves. Saving the file applies it at once.

This example writes every setting with its default, except for the three lines marked as changes:

```kdl
// ~/.config/gnoblin/config.kdl
window-management {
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
    edge-tiling true                    // changed: drop on a screen edge to tile
    constrain-drag-to-work-area true

    // Unresponsive windows
    check-alive-timeout 10000           // changed: wait 10 seconds before the alert
}
```

## Focus

| Setting                        | Accepted values                    | Default   |
| ------------------------------ | ---------------------------------- | --------- |
| `focus-mode`                   | `click`, `hover`, `hover-strict`   | `click`   |
| `focus-new-windows`            | `allow`, `prevent`                 | `prevent` |
| `focus-change-on-pointer-rest` | `true`, `false`                    | `false`   |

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

| Setting            | Accepted values                  | Default |
| ------------------ | -------------------------------- | ------- |
| `raise-on-click`   | `true`, `false`                  | `true`  |
| `auto-raise`       | `true`, `false`                  | `false` |
| `auto-raise-delay` | `0` to `10000` milliseconds      | `500`   |

- `raise-on-click` brings a window to the front when you click it. With `false`, a click focuses the window and leaves the
  stacking alone.
- `auto-raise` brings the focused window to the front `auto-raise-delay` milliseconds after it takes the focus. It is for
  `hover` focus, where the focus changes without a click.

## Titlebar clicks

| Setting                        | Default           |
| ------------------------------ | ----------------- |
| `action-double-click-titlebar` | `toggle-maximize` |
| `action-middle-click-titlebar` | `lower`           |
| `action-right-click-titlebar`  | `menu`            |

Each takes one of these:

- `toggle-maximize`: maximise the window, or restore it.
- `toggle-maximize-horizontally`, `toggle-maximize-vertically`: maximise it in one direction only, or restore it.
- `minimize`: minimise the window.
- `lower`: send the window behind the others.
- `menu`: open the [window menu](/guides/window-menu).
- `none`: do nothing.

These apply to the titlebars Gnoblin draws, such as those of the built-in desktop. A window that draws its own titlebar
decides for itself.

## Dragging

| Setting                       | Accepted values   | Default |
| ----------------------------- | ----------------- | ------- |
| `edge-tiling`                 | `true`, `false`   | `false` |
| `constrain-drag-to-work-area` | `true`, `false`   | `true`  |

- `edge-tiling true` tiles a window you drop on a screen edge: the left or right half of the work area, or all of it at the
  top. [Shortcuts](/guides/shortcuts#move-resize-and-snap-windows) has the details.
- `constrain-drag-to-work-area` keeps a dragged window inside the work area, the part of the monitor that bars and panels do
  not reserve. With `false` a window can be dragged under a bar or partly off the screen.

## Unresponsive windows

| Setting               | Accepted values                     | Default |
| --------------------- | ----------------------------------- | ------- |
| `check-alive-timeout` | `0` to `4294967295` milliseconds    | `5000`  |

Gnoblin pings a window's app, and an app that does not answer within `check-alive-timeout` milliseconds is not responding.
The built-in desktop then shows the alert with Wait and Force quit; see [Window menu](/guides/window-menu).

## Settings with no effect

`attach-modal-dialogs` and `disable-workarounds` are accepted and checked, and change nothing. A reload that changes one
says so in a note.
