# Touchpad gestures

The bundled `touchpad-gestures` plugin runs a command when you swipe or pinch on the touchpad. Its block in `config.kdl`
lists the gestures, each with a name of your choosing:

```kdl
// ~/.config/gnoblin/config.kdl
touchpad-gestures {
    // Four fingers up opens the launcher.
    gesture "four-up" {
        gesture "swipe"
        fingers 4
        path {
            point 1 {
                x 0
                y 0
            }
            point 2 {
                x 0
                y -0.6
            }
        }
        command "fuzzel"
    }
    // A three-finger pinch in mutes the sound. A key can also be a property of the gesture's line.
    gesture "pinch-mute" gesture="pinch" fingers=3 direction="in" command="wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"
}
```

| Setting     | Accepted values                                                    | Default            | Meaning                                        |
| ----------- | ------------------------------------------------------------------ | ------------------ | ---------------------------------------------- |
| name        | The key after `gesture`: 1 to 64 letters, digits, `_` or `-`       | required           | Names the gesture in the log                   |
| `gesture`   | `swipe` or `pinch`                                                 | required           | The kind of movement                           |
| `fingers`   | `2` to `5`                                                         | required           | How many fingers touch the pad                 |
| `path`      | 2 to 16 `point` blocks; for a swipe only                           | required for swipe | The shape of the swipe                         |
| `direction` | `in` (fingers together) or `out` (fingers apart); for a pinch only | required for pinch | Which way the pinch goes                       |
| `command`   | The program, then each argument as a separate string               | required           | What runs when the gesture ends                |
| `threshold` | Swipe: `16` to `240`. Pinch: `0.05` to `0.5`                       | `48` / `0.12`      | Swipe distance, or the change in finger spread |
| `tolerance` | `0.05` to `0.5`; for a swipe only                                  | `0.22`             | How closely a swipe must follow its path       |

- A path starts at `x 0` and `y 0`, and each point is from `-1` to `1`: `x` grows to the right and `y` grows downwards, so
  `y -0.6` is up. A path with a bend, such as down then right, matches only a swipe that bends the same way.
- `command` written as a child takes each argument as a separate string. Written as a property
  (`command="wpctl set-mute …"`) it is one string split into words as a shell splits them: quotes keep spaces in one word,
  and no shell runs.
- When the fingers touch, the plugin has the gesture with that kind and finger count, and no app sees it. It runs the
  command when they lift, if the movement matched; a movement that does not match runs nothing.
- Two gestures with the same kind and finger count would compete for one movement: the first is used, and the second is
  left out.
- Gestures run only while the session is unlocked.
- A gesture with a mistake is logged with the file and line, and the others still work. `gnoblinctl config validate` does
  not check the gestures: the plugin checks them when it reads its block. Saving the block reloads the plugin.
- `touchpad-gestures false` turns every gesture off.

Two plugins cannot have one gesture: the first to claim it keeps it, and the log says the other claim was refused. The
bundled `workspace-slide` plugin starts before `touchpad-gestures` and takes the three-finger swipe, so give your own
gestures four fingers, or a pinch.


## Next: input devices in a plugin

[Input devices in a plugin](/guides/input-in-plugins) binds gestures to actions in code.
