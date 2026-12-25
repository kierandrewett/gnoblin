# X11 apps

Gnoblin runs X11 apps through Xwayland, its X server. It starts the server when the first X11 app connects, so
`pgrep -x Xwayland` prints nothing until then. Once the server is ready, the programs the session starts get `DISPLAY`;
see [Autostart](/guides/autostart#what-a-program-gets).

The `xwayland` section of [config.kdl](/guides/configuration-files) sets what X11 apps may do. Saving the file applies it.

```kdl
// ~/.config/gnoblin/config.kdl
xwayland {
    // Let X11 apps take keyboard grabs, but only these two.
    allow-grabs true
    grab-access-rules "VirtualBox Machine" "remmina*"
    allow-byte-swapped-clients false
    // Turn off the XTEST extension, which lets an X11 app type and click for you.
    disable-extensions "xtest"
    // 0 picks the scale from the monitors.
    scaling-factor 0
}
```

## Settings

| Setting                      | Accepted values                   | Default |
| ---------------------------- | --------------------------------- | ------- |
| `allow-grabs`                | `true`, `false`                   | `false` |
| `grab-access-rules`          | A list of patterns, each a string | empty   |
| `allow-byte-swapped-clients` | `true`, `false`                   | `false` |
| `disable-extensions`         | A list of `security` and `xtest`  | empty   |
| `scaling-factor`             | `0`, or a number from `0.5` up    | `0`     |

### Keyboard grabs

A grab is what an X11 menu, remote desktop or virtual machine window takes so that it hears every key, including the ones
Gnoblin uses. With `allow-grabs false` no X11 app may take one.

With `allow-grabs true`, `grab-access-rules` says which apps may:

- An empty list lets every X11 app take a grab.
- Each pattern is matched against the app's X11 class and instance name, with case mattering. `*` matches any run of
  characters and `?` any one character.
- A pattern that starts with `!` refuses the apps it matches, and wins over any other pattern.
- With patterns in the list, an app that matches none of them is refused.

`xprop WM_CLASS`, then a click on the app's window, prints its instance and class.

### Other settings

- `allow-byte-swapped-clients` lets an X11 app whose byte order differs from the server's connect. Such apps run on another
  machine; leave it `false` unless you need one.
- `disable-extensions` turns off X server extensions: `security` is the SECURITY extension, and `xtest` is XTEST, which lets
  an app send key presses and clicks as if they were yours.
- `scaling-factor` is the scale X11 apps are drawn at. `0` follows the monitors; a fixed value such as `2` suits a monitor
  whose scale X11 apps do not follow.
- The pointer over a GTK app is as large as over any other window, at any scale: the pointer size the apps read from the desktop's
  settings is multiplied by the scale.
- Where an app chooses no pointer of its own, the desktop's arrow shows at that same size, from the theme the `cursor` block names.

## Title bars that X11 apps draw

An X11 app that draws its own title bar and borders asks to be moved or resized when you drag them. The window follows
the pointer until you let go of the button, and a resize takes the border the app names, as for any app: see
[Move and resize windows](/guides/window-management#move-and-resize-windows). With no plugin that answers these
requests, the window stays where it is.

## Menus and tooltips

An X11 app draws its menus, tooltips and drop-down lists where it chooses. Gnoblin shows each one there, over the app's
windows and over bars and docks, and under the `overlay` layer. Each takes the pointer where it is drawn and never takes
the keyboard focus from the window you were using.

A menu belongs to one window of its app: the window it names as its owner, or else another window of the app. It is
shown and hidden with that window. Plugins see it as a popup of that window, not as a window of its own.

## When X11 apps misbehave

[Troubleshooting](/troubleshooting#x11-apps-closed-but-wayland-apps-kept-running) covers an X server that stops and an X11
app that opens at 1 by 1 pixel.

## Next: monitors

[Monitors](/guides/monitors) sets the mode, scale and position of each screen.
