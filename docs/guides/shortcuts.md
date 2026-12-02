# Shortcuts

A shortcut binds a key chord to a program. Declare each one as a table named `shortcuts.NAME` in your
[config.toml](/guides/configuration-files), then run `gnoblinctl config reload`. A shortcut applies at once, with no new session.

## Start a program with a key

This opens a terminal with Super+Enter and a launcher with Super+D:

```toml
# ~/.config/gnoblin/config.toml

# Super+Return starts foot.
[shortcuts.terminal]
binding = "<Super>Return"
command = ["foot"]

# Super+D starts fuzzel.
[shortcuts.launcher]
binding = "<Super>d"
command = ["fuzzel"]
```

Replace `foot` and `fuzzel` with programs that are installed. Press the keys: the program opens.

![Fuzzel searching for Firefox on a clean Waybar desktop, with the pointer visible](../images/gnoblin-waybar-launcher.png)

## Shortcut settings

The table name, such as `terminal`, identifies the shortcut in messages. It is 1 to 64 letters, digits, underscores or
dashes. Each shortcut has these settings:

| Setting   | Accepts                      | Default | Effect                                                     |
| --------- | ---------------------------- | ------- | ---------------------------------------------------------- |
| `binding` | One key chord (required)     |         | The keys that start the command. See [Chords](#chords).    |
| `command` | A list of strings (required) |         | The program, then each argument as its own string.         |
| `trigger` | `press` or `release`         | `press` | `press` runs on key down, `release` runs when it comes up. |
| `enable`  | `true` or `false`            | `true`  | `false` keeps the shortcut in the file but unbound.        |

This shortcut runs on release, and a second one is kept in the file but switched off:

```toml
# Runs when Super+K is released, not when it is pressed.
[shortcuts.notify]
binding = "<Super>k"
command = ["notify-send", "Gnoblin", "hello"]
trigger = "release"

# Switched off: the chord is free for another shortcut.
[shortcuts.old-launcher]
binding = "<Alt>F2"
command = ["gmrun"]
enable = false
```

## Chords

A chord is modifiers and one key. Write the modifiers in angle brackets before the key, or join them to the key with `+`:

| Written             | Keys                              |
| ------------------- | --------------------------------- |
| `"<Super>Return"`   | Super + Enter                     |
| `"Super+Return"`    | The same chord in the plus form   |
| `"<Super><Shift>q"` | Super + Shift + Q                 |
| `"<Alt>F8"`         | Alt + F8                          |
| `"XF86AudioMute"`   | The mute key, with no modifier    |
| `"Super"`           | A tap of Super, with no other key |

- The modifiers are `<Shift>`, `<Control>`, `<Alt>`, `<Meta>`, `<Super>` and `<Hyper>`. Super is usually the key with the
  Windows logo. Names are not case-sensitive, and the order does not matter.
- `<Ctrl>`, `<Ctl>` and `<Primary>` mean `<Control>`, and `<Mod1>` means `<Alt>`. `<Mod2>` to `<Mod5>` are refused, because
  the key behind them depends on the keyboard layout.
- The key is an XKB keysym name, such as `Return`, `F9`, `q` or `XF86AudioMute`. The `XF86` prefix is optional, so
  `AudioMute` is the same key. `Above_Tab` is the key above Tab on any layout, and `0x3f` names a key by its hardware code
  (two hex digits, `0x01` to `0xff`).
- In the plus form a key that is the plus sign is `plus`, so Super and plus is `Super+plus`. A chord that mixes both forms is
  refused.
- A chord is one key. There are no sequences such as Super+A followed by Super+B.
- Spaces and dashes are refused: `Super Alt F9` and `ctrl-q` are not chords.

A shortcut refused for a bad chord is named in the report with the form to write instead.

## Commands and shell syntax

A command runs directly. `$HOME`, `~`, pipes and redirection are not expanded. Use an absolute path, a program on `PATH`, or
start a shell yourself:

```toml
# Appends the time to ~/shortcut.log when you press Super+Shift+T.
# `sh -c` is a shell, so $HOME and the redirection work inside the string.
[shortcuts.log-time]
binding = "<Super><Shift>t"
command = ["sh", "-c", 'date >> "$HOME/shortcut.log"']
```

## Media and brightness keys

Keys such as the volume keys have keysym names that start with `XF86`. This binds them to WirePlumber's `wpctl`, to
`playerctl` and to `brightnessctl`. Install the programs you use:

```toml
# Volume: raise, lower and mute the default speaker.
[shortcuts.volume-up]
binding = "XF86AudioRaiseVolume"
command = ["wpctl", "set-volume", "-l", "1", "@DEFAULT_AUDIO_SINK@", "5%+"]

[shortcuts.volume-down]
binding = "XF86AudioLowerVolume"
command = ["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"]

[shortcuts.mute]
binding = "XF86AudioMute"
command = ["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]

# Playback: play or pause the active player.
[shortcuts.play-pause]
binding = "XF86AudioPlay"
command = ["playerctl", "play-pause"]

# Screen brightness, for hardware and permissions that `brightnessctl` supports.
[shortcuts.brighter]
binding = "XF86MonBrightnessUp"
command = ["brightnessctl", "set", "5%+"]

[shortcuts.dimmer]
binding = "XF86MonBrightnessDown"
command = ["brightnessctl", "set", "5%-"]
```

## Two shortcuts on one chord

A chord belongs to one shortcut. When two shortcuts name the same chord, the compositor refuses the new set of shortcuts and
keeps the one it had before, and `gnoblinctl config reload` reports the refusal. Change one chord, or set `enable = false`
on the shortcut you do not want.

For touchpad swipes and pinches, see [Input devices](/guides/input-devices#touchpad-gestures).
