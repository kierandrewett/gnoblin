# Configuration files

Gnoblin reads one settings file, `config.toml`, from the config directory: `$XDG_CONFIG_HOME/gnoblin` when that variable is
an absolute path, and `~/.config/gnoblin` otherwise. With no file the session runs on the defaults, so you only write the
settings you want to change.

The file is [TOML](https://toml.io/). Each top-level table is one section, and each guide on this site names the section it
covers. This example sets a shortcut, starts a bar with the session and turns on the dark colour scheme:

```toml
# ~/.config/gnoblin/config.toml

# A shortcut: Super+Return starts a terminal.
[shortcuts.terminal]
binding = "<Super>Return"
command = ["foot"]

# A program that starts with the session.
[autostart.waybar]
command = ["waybar"]

# A setting of a section: applications are told you prefer dark.
[appearance]
color-scheme = "prefer-dark"
```

## Sections

| Section                                 | What it sets                                     | Guide                                                             |
| --------------------------------------- | ------------------------------------------------ | ----------------------------------------------------------------- |
| `shortcuts`                             | Keys that start a program                        | [Shortcuts](/guides/shortcuts)                                    |
| `window-management`                     | Focus, raising and titlebar clicks               | [Window behaviour](/guides/window-behaviour)                      |
| `xwayland`                              | The X11 server and what it may do                | [Window behaviour](/guides/window-behaviour#x11-apps)             |
| `appearance`, `cursor`, `accessibility` | Colour scheme, accent, pointer theme, magnifier  | [Appearance](/guides/appearance)                                  |
| `monitors`                              | Scale applied to every monitor                   | [Monitors](/guides/monitors)                                      |
| `input`, `input-sources`                | Keyboard, mouse, touchpad and layouts            | [Input devices](/guides/input-devices)                            |
| `touchpad-gestures`                     | Touchpad swipes and pinches that start a program | [Input devices](/guides/input-devices#touchpad-gestures)          |
| `workspaces`                            | The declared workspaces                          | [Workspaces](/guides/workspaces)                                  |
| `autostart`                             | Programs that start with the session             | [Autostart](/guides/autostart)                                    |
| `dialogs`                               | The look of the built-in dialogs                 | [Dialogs](/guides/dialogs)                                        |
| `keyring`, `location`                   | The built-in keyring and the location policy     | [Desktop services](/guides/desktop-services)                      |
| `protocols`                             | Wayland interfaces to stop advertising           | [Wayland protocols](/wayland-protocols)                           |
| `compositor`                            | Backend, renderer and memory limits              | [Start Gnoblin](/starting-gnoblin#run-in-a-window-or-on-hardware) |
| `logging`                               | What is logged and where                         | [Logging](/guides/logging)                                        |

## Check and reload

Edit the file, then check it and apply it from a terminal:

```sh
gnoblinctl config validate ~/.config/gnoblin/config.toml   # check the file; no session needed
gnoblinctl config reload                                    # apply it to the running session
gnoblinctl config get                                       # print the settings the session last accepted
```

- `validate` prints `valid` and exits 0, or names each problem with its place in the file and the values that setting
  accepts. It needs no running session.
- `reload` applies every setting that can change live and prints a line for each accepted setting that did not apply:
  `restart required` means the program that reads it does so once, at start, so the change takes effect in the next session.
- Each guide says whether a setting is live or read at start.

## When a setting is wrong

A mistake in one section never costs you the others:

- The section that holds the problem is dropped, and every valid section is kept. The report lists every problem, each
  with the setting's path, such as `input.touchpad.speed`, and the values it accepts.
- A reload that is refused leaves the running settings in place, and `gnoblinctl config reload` prints what to fix.
- Gnoblin keeps the last accepted settings, so a broken edit made while the session was closed cannot leave you without them.

A setting whose value is a boolean or a number can also take the string `"inherit"` where its guide says so: the setting
then follows the system's own value instead of one you chose.

```toml
# Follow the system's tap-to-click setting rather than forcing one.
[input.touchpad]
tap-to-click = "inherit"
```
