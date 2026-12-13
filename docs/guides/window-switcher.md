# Window switcher and overview

Two bundled plugins show your windows: `window-switcher` cycles through them with `Alt+Tab`, and `overview` shows every
workspace and its windows at once. Both draw their own pictures in the accent colour of your
[appearance](/guides/appearance) block, with 12 pixel corners. Each window in them is a live picture of the window, a
window on another workspace too.

To turn either off, write `window-switcher false` or `overview false` in `config.kdl`; see
[Plugins](/plugins#turn-a-plugin-off).

## Switch windows

Hold `Alt` and press `Tab`. The switcher opens on the monitor under the pointer with a picture and the title of each
window, the one you used last first. The window you used before the current one is chosen.

- Press `Tab` again to choose the next window, `Shift+Tab` or the left arrow to go back.
- Let go of `Alt`, or press Return, to switch: the window is focused and raised. A window on another workspace shows that
  workspace, and a minimised window comes back.
- Press Escape to close the switcher and change nothing.

A quick `Alt+Tab` switches to the window you used before without drawing the switcher.

```kdl
// ~/.config/gnoblin/config.kdl
window-switcher {
    binding "Alt+Tab"
    scope "all"
    thumbnail-size 240
}
```

| Key               | Accepted values              | Default             | Effect                                                     |
| ----------------- | ---------------------------- | ------------------- | ---------------------------------------------------------- |
| `binding`         | A chord, such as `Super+Tab` | `Alt+Tab`           | The chord that opens the switcher and moves on             |
| `reverse-binding` | A chord                      | `binding` + `Shift` | The chord that moves back                                  |
| `scope`           | `workspace` or `all`         | `workspace`         | The windows of the active workspace, or of every workspace |
| `thumbnail-size`  | 64 to 512                    | 200                 | The width of a window's picture, in pixels                 |

Letting go of the chord's modifier switches, so a `binding` with no modifier switches only on Return. With many windows
the pictures get smaller so the switcher fits the monitor.

`Alt`, `Super` and the other modifiers are the keys your keyboard layout makes them. With an XKB option that moves a
modifier, such as `altwin:swap_alt_win` or `caps:super`, letting go of the key your layout makes `Alt` switches. A
virtual keyboard with its own layout works the same way.

## Overview

The overview shows a card for each workspace, with its windows where they are on the monitor, on the monitor under the
pointer. The workspace the monitor shows is outlined in the accent colour.

It opens and closes when:

- The pointer rests in the top-left corner of a monitor for 150 ms.
- You tap `Super` on its own. `Super` with another key or a click is that chord as before. `Super` is the key your
  layout makes `Super`, so after `caps:super` a tap of Caps Lock opens it too. A window that grabs the keyboard's
  shortcuts, such as a remote desktop or a virtual machine viewer, keeps the tap while it is focused.
- You pinch in with four fingers on the touchpad. A pinch out closes it.
- A shortcut calls `overview::toggle`: `overview-key binding="Super+w" call="overview::toggle"` in the
  [shortcuts](/guides/shortcuts) block.

While it is open:

- Click a window to show its workspace and focus the window.
- Click a card to show that workspace.
- Drag a window to another card to move it to that workspace. A window you drop is raised over the windows it lands on.
- Click outside the cards, or press Escape, to close the overview.

The windows fly from their places to the cards as it opens, and back as it closes, each with its titlebar. With
`reduced-motion true` in the appearance block they do not move.

You can change your mind part way. Tap `Super` again, or use the hot corner or the pinch, and the windows turn back from
where they are. Escape turns an opening back too. However quickly you tap, the overview ends open after an odd number of
taps and closed after an even number.

```kdl
// ~/.config/gnoblin/config.kdl
overview {
    hot-corner "top-right"
    hot-corner-delay 300
    super-tap false
    pinch-fingers 3
}
```

| Key                | Accepted values                                                  | Default    | Effect                                        |
| ------------------ | ---------------------------------------------------------------- | ---------- | --------------------------------------------- |
| `hot-corner`       | `top-left`, `top-right`, `bottom-left`, `bottom-right` or `none` | `top-left` | The corner that opens the overview            |
| `hot-corner-delay` | 0 to 2000                                                        | 150        | How long the pointer rests there first, in ms |
| `super-tap`        | `true`, `false`                                                  | `true`     | Whether a tap of `Super` opens it             |
| `pinch-fingers`    | 2 to 5, or `false`                                               | 4          | The fingers of the pinch, or no pinch         |

With no workspaces declared, the overview shows one card with every window.
