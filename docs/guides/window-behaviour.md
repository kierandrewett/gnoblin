# Window behaviour

This page covers how focus moves, what raises a window, what a click on a titlebar does and how Gnoblin treats X11 apps.
The settings go in the `[window-management]` and `[xwayland]` sections of your
[config.toml](/guides/configuration-files), and every one is live: run `gnoblinctl config reload` to apply a change.

```toml
# ~/.config/gnoblin/config.toml

[window-management]
focus-mode = "hover"                  # entering a window focuses it
raise-on-click = true                 # a click brings the window to the front
action-double-click-titlebar = "toggle-maximize"
```

## Focus

| Setting                        | Accepts                            | Default   | Effect                                                         |
| ------------------------------ | ---------------------------------- | --------- | -------------------------------------------------------------- |
| `focus-mode`                   | `click`, `hover` or `hover-strict` | `click`   | When pointer movement changes focus. See below.                |
| `focus-new-windows`            | `allow` or `prevent`               | `prevent` | Whether a new window may take the keyboard focus.              |
| `focus-change-on-pointer-rest` | `true` or `false`                  | `false`   | Change focus only after the pointer rests over another window. |

The modes of `focus-mode`:

- `click`: only a click changes focus.
- `hover`: entering a window focuses it, and leaving it keeps the focus where it was.
- `hover-strict`: entering a window focuses it, and leaving it for the desktop clears the focus.

The values of `focus-new-windows`:

- `prevent` keeps focus-stealing prevention on. A window from an app that is not the focused app opens behind the focused window
  and the compositor marks it as wanting attention.
- `allow` lets a new window take the focus when the request follows recent activity from that app.

`wl-copy` from `wl-clipboard` can block when its new window does not take the focus, because it waits for the keyboard before it
sets the clipboard. Click its window to give it the focus.

## Raising

| Setting            | Accepts           | Default | Effect                                       |
| ------------------ | ----------------- | ------- | -------------------------------------------- |
| `raise-on-click`   | `true` or `false` | `true`  | Raises a window when it is clicked.          |
| `auto-raise`       | `true` or `false` | `false` | Raises the focused window after a delay.     |
| `auto-raise-delay` | 0 to 10000        | `500`   | The delay for `auto-raise`, in milliseconds. |

## Titlebar clicks

Three settings choose what a click on a window's titlebar does. Each takes one of these values:

| Value                          | Effect                                 |
| ------------------------------ | -------------------------------------- |
| `toggle-maximize`              | Maximises the window, or restores it.  |
| `toggle-maximize-horizontally` | Maximises or restores the width only.  |
| `toggle-maximize-vertically`   | Maximises or restores the height only. |
| `minimize`                     | Minimises the window.                  |
| `lower`                        | Lowers the window behind the others.   |
| `menu`                         | Opens the window menu.                 |
| `none`                         | Does nothing.                          |

| Setting                        | Default           | Click                           |
| ------------------------------ | ----------------- | ------------------------------- |
| `action-double-click-titlebar` | `toggle-maximize` | A double click.                 |
| `action-middle-click-titlebar` | `lower`           | A click with the middle button. |
| `action-right-click-titlebar`  | `menu`            | A click with the right button.  |

## Moving windows

| Setting                       | Accepts           | Default | Effect                                                 |
| ----------------------------- | ----------------- | ------- | ------------------------------------------------------ |
| `edge-tiling`                 | `true` or `false` | `false` | Dragging a window to a screen edge tiles it.           |
| `constrain-drag-to-work-area` | `true` or `false` | `true`  | Keeps a dragged window inside the area the bars leave. |

## Windows that stop answering

The compositor pings each client that has a window. A client that leaves a ping unanswered for longer than
`check-alive-timeout` has its windows marked `unresponsive`.

| Setting               | Accepts         | Default | Effect                                                           |
| --------------------- | --------------- | ------- | ---------------------------------------------------------------- |
| `check-alive-timeout` | 0 to 4294967295 | `5000`  | Milliseconds a client may take to answer. 0 turns the pings off. |

Read the mark and end the program from a terminal:

```sh
# List the windows with their ids.
gnoblinctl window list

# Is window 12 unresponsive?
gnoblinctl window get 12 unresponsive

# Ask window 12 to close, or end its process.
gnoblinctl window call 12 close
gnoblinctl window call 12 kill
```

`close` asks the app to close and the app may refuse. `kill` ends the process that owns the window. The compositor refuses to
kill itself, init or a window whose process it cannot name.

## X11 apps

X11 apps run through Xwayland, which starts when the first X11 app connects. `pgrep -x Xwayland` prints nothing until then.

```toml
[xwayland]
allow-grabs = false          # X11 apps may not grab the keyboard
scaling-factor = 0           # 0 scales automatically
```

| Setting                      | Accepts                       | Default | Effect                                                           |
| ---------------------------- | ----------------------------- | ------- | ---------------------------------------------------------------- |
| `allow-grabs`                | `true` or `false`             | `false` | Lets X11 clients grab the keyboard on override-redirect windows. |
| `allow-byte-swapped-clients` | `true` or `false`             | `false` | Lets clients whose byte order differs from the server's connect. |
| `grab-access-rules`          | A list of strings             | none    | Resource names or classes that may take a grab.                  |
| `disable-extensions`         | A list of `security`, `xtest` | none    | X extensions to turn off.                                        |
| `scaling-factor`             | `0`, or 0.5 and above         | `0`     | `0` scales automatically, otherwise the scale X11 apps are told. |

A change restarts the X server, and only when the settings differ. The reload is refused while X11 windows are open, and the
report says so: close them and reload again.

If Xwayland stops, every X11 app closes and the Wayland apps keep running. Start the app again.
