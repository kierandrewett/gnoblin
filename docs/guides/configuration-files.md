# Configuration files

Gnoblin reads its settings from one file, `config.kdl`, in the config directory: `~/.config/gnoblin`, or
`$XDG_CONFIG_HOME/gnoblin` when that variable is an absolute path. It is data, written in [KDL](https://kdl.dev), and it can
include other files.

The file is optional. Without it the session starts from the built-in configuration and runs the
[bundled plugins](/plugins#bundled-plugins). Each top-level section, such as `input`, `output` or
`shortcuts`, configures one part of the session; [The sections](#the-sections) lists them with the page that covers each.

A plugin can write some settings too, such as a device's or `user-shaders` in the `compositor` section. Gnoblin keeps what
plugins write and lays `config.kdl` over it, in the running session and at every later login:

- A section the file names is the file's whole, so a value a plugin wrote in that section is not used.
- A section the file leaves out is what the plugins wrote.

## Write config.kdl

A section is a node named after what it configures, and a setting is a node inside it. Everything is checked when the file is
read, and a mistake names the file, line and column it was written at.

```kdl
// ~/.config/gnoblin/config.kdl

// A section: the keyboard's repeat behaviour, two blocks deep.
input {
    keyboard {
        // Milliseconds a held key waits before it starts to repeat.
        delay 250
        // Milliseconds between repeats.
        repeat-interval 33
    }
}

// A plugin's block with one setting: focus follows the pointer.
window-state {
    focus-mode "hover"
}

// Some sections hold a node for each thing, keyed by its name. This one is a monitor,
// named by its connector. `gnoblinctl output list` prints the names.
output "DP-1" {
    mode "2560x1440@144"
    scale 1.25
    position x=0 y=0
}
```

The syntax to know:

- `//` starts a comment, and `/-` in front of a node turns the whole node off.
- Strings are written in double quotes.
- A boolean is `true` or `false`, written bare. KDL's own `#true` and `#false` mean the same. Both are booleans, so a setting that
  holds text refuses either of them.
- A quoted `"true"` is a string. Where a boolean belongs it is an error that tells you to drop the quotes, and where text
  belongs it is the text.

Check a file without starting a session:

```sh
gnoblinctl config validate                # your ~/.config/gnoblin/config.kdl, and every file it includes
gnoblinctl config validate ./other.kdl    # one file you name
```

With no file, an absent `config.kdl` is valid: the session starts from the built-in configuration. The check prints each
problem as `file:line:column: text`, and exits 1 when there is an error. A top-level section whose name is within two typing
mistakes of a compositor section (see [Plugin sections](#plugin-sections)) is a warning, and the file still validates.

## Split config.kdl into files

A top-level `include` reads another file at that place. The included nodes take the line's place, so where you put the line
decides what overrides what: a drop-in directory that should override goes at the end, and one that supplies defaults goes at
the top.

```kdl
// ~/.config/gnoblin/config.kdl

// Defaults first: a file here can be overridden by anything below it.
include "defaults.kdl"

window-state {
    focus-mode "hover"
}

// Every .kdl file in conf.d, in file name order: 10-monitors.kdl before 20-input.kdl.
// An empty or missing conf.d is fine, so you can create it later.
include "conf.d/*.kdl"

// One file that may not exist on this machine. A missing file is a warning, not an error.
include "~/.config/gnoblin/local.kdl" optional=true
```

```kdl
// ~/.config/gnoblin/conf.d/10-monitors.kdl
// A drop-in is an ordinary file of sections. Nothing marks it as a fragment.
output "DP-1" {
    scale 1.5
}
```

| Rule            | Behaviour                                                                                                                                       |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| Where           | At the top level only. An `include` inside a section is an error.                                                                               |
| Paths           | Relative to the file that includes them. `~/` is your home directory. An absolute path works. No `$VARS`.                                       |
| Globs           | `*`, `?` and `[abc]` within one path part, and `**` for any depth.                                                                              |
| Glob order      | By byte order of the path, so `10-a.kdl` comes before `20-b.kdl`.                                                                               |
| Hidden files    | Wildcards never match a leading `.`; write it out (`.*.kdl`) to include hidden files. Never a directory.                                        |
| Empty glob      | Not an error.                                                                                                                                   |
| Missing file    | An error that names the `include` line. With `optional=true` it is a warning.                                                                   |
| Unreadable file | Always an error, even with `optional`: permission denied, a directory, a named pipe or device, not UTF-8.                                       |
| Masked file     | A symlink to `/dev/null` reads as empty, so `ln -s /dev/null conf.d/20-b.kdl` turns that drop-in off. Putting the file back applies it at once. |
| Syntax error    | Always an error, in any file.                                                                                                                   |
| Nesting         | A file may include files. More than 16 levels deep is an error.                                                                                 |
| Cycles          | An error that prints the chain, such as `config.kdl → a.kdl → b.kdl → a.kdl`.                                                                   |
| The same file   | A second include of a file is skipped with a warning that names both lines.                                                                     |

### How sections merge

The includes are expanded first: an included file's nodes stand where its `include` line is. The nodes are then applied in
that order, one after the other, so a line after an `include` beats what the include wrote, and a line before it loses to it.
`gnoblinctl config validate` and the session read one document.

- **A block** (`input { ... }`) merges with an earlier block of the same name, setting by setting, at any depth.
- **A keyed block** (`output "DP-1" { ... }`) merges with the earlier block of the same name and key.
- **A setting** (`scale 1.5`) replaces the earlier setting of that name whole. Inside a plugin section, settings follow
  the rules in [How plugin sections merge](#how-plugin-sections-merge).
- **An entry of a list or table**, such as an output, is one entry whichever way it is written: `output "DP-1" { ... }` and
  `output { DP-1 { ... } }` merge with each other like two keyed blocks.
- Writing one entry twice in the same stretch of a file (with no `include` line between the two) is an error, because one of
  them is a mistake. After an `include` line, writing it again applies over what came before.
- A merged node stays where it first appeared, and a message about it names the file and line that wrote it last.

There is no way to delete an earlier node. A thing is turned off with its own setting, which a later file can set, as in
`launcher false` for a plugin.

```kdl
// ~/.config/gnoblin/conf.d/90-laptop.kdl
// Merges with the output "DP-1" above: the mode stays, the scale changes.
output "DP-1" {
    scale 2
}

// A later file turns a plugin off.
launcher false
```

A node that has a block takes no properties: `output "DP-1" scale=2 { }` is an error that says `properties are not allowed on a
block`. Write them as settings inside the block. A node without a block may have them (`position x=0 y=0`). A node that has a
block also takes one argument at most, its key, so `output "DP-1" "extra" { }` is an error.

Keys and lists follow these rules:

- An entry's key is a string or a whole number, so `output false` is an error, not an output named `false`.
- A list or table such as `output` takes its entries in a block and no properties, so `output x=1` is an error.
- In the block of a table, an entry is keyed by its name (`DP-1 { }`) and takes no second key, so `DP-1 "x" { }` is an
  error.

Key chords in a node name or a key are written in one form before the merge, so `Shift+Super+1` and `Super+Shift+1` are one
key. Name these keys as follows:

- the logo key is `Super`; `Mod4` and `Logo` are refused with a message
- the minus and plus keys are `minus` and `plus`, as in `Control+minus`
- a letter can be written in either case: `Super+Shift+e` and `Super+Shift+E` are the same chord

## Plugin sections

A top-level node that is not one of the compositor's own sections (`input`, `output`, `window-management` and so on) is a
plugin section: it turns a plugin on or off and says where its file is. The session applies a change when you save the
file. [Plugins](/plugins) covers the keys, the bundled plugins and the load order.

```kdl
// ~/.config/gnoblin/config.kdl

// `launcher false` is the short form of `launcher { enabled false }`. Only a plugin section has it: write a compositor
// section as a block, such as `keyring { enabled false }`.
launcher false

// A plugin of your own, loaded from its file. Gnoblin watches the file of every plugin that is on and reloads the plugin
// when it changes.
my-tiler {
    path "~/dev/my-tiler/target/debug/libmy_tiler.so"
}
```

Gnoblin checks the keys `enabled` and `path`: a mistake in one is an error that leaves no document (see
[Reload config.kdl](#reload-config-kdl)). Every other key in a plugin section belongs to the plugin and is kept as written,
except `watch`: it is a removed key, and a line with it is a warning and is dropped.

A name within two typing mistakes of one of the compositor's sections, such as `cursr`, is a warning that says what you
probably meant. Any other name is taken as a plugin's. A plugin that is not bundled and has no file is `missing` in
`gnoblinctl plugin list`, and the error lists where Gnoblin looked.

### How plugin sections merge

A plugin has no schema that tells Gnoblin which of its keys are single settings and which are lists, so a plugin section
merges by where each line is written. A stretch is the part of one file between two `include` lines.

1. Lines of one name written in one stretch are all kept, in the order written: `workspace "a"` and `workspace "b"` are
   two workspaces.
2. A line of that name in a later stretch (another file, or after an `include` line) replaces every earlier line of the
   name. That is how `config.kdl` overrides a setting, or a whole list, that a drop-in wrote.
3. A block with a key (`rule "web" { ... }`, `workspace "chat" { }`) merges with the block of the same name and key, in
   any file, as in the compositor's sections. So does a line with a key and properties (`gesture "mute" fingers=3`).
4. The host's keys `enabled` and `path` are single settings: a later one replaces the earlier one.

A line is never keyed by a number or a boolean, so `radius 5` is the setting `radius`. A setting written twice in one
stretch, such as `radius 5` and `radius 10` in one block, is reported by the plugin with both lines, and the plugin uses
neither value.

```kdl
// ~/.config/gnoblin/conf.d/10-blur.kdl
blur {
    radius 5
    passes 2
}

// ~/.config/gnoblin/config.kdl, after its include of conf.d: the radius is 10, the passes stay 2.
blur {
    radius 10
}
```

## Reload config.kdl

A running session watches each of these directories by itself:

- the directory of `config.kdl` and of every file it includes, for files made, written, removed and renamed in it
- every directory a glob reads, the same
- every directory on the way to them, only for the directory itself being moved, replaced or removed: files other programs
  make in your home directory or the runtime directory change nothing

Saving a file, an editor's save-and-rename, adding a file to a glob's directory, or moving a directory of files in where a
glob reads applies the new document. A glob over a directory that does not exist yet watches the nearest directory above it,
so creating `conf.d/` counts.

A directory you can enter but not list, such as one of yours with mode `0311`, cannot be watched. The session logs a warning
once, and a change below it applies at the next `gnoblinctl config reload` or the next change Gnoblin does see.

Symlinks are followed, every one on the way:

- A configuration directory, a drop-in directory, a `config.kdl` or an include that is a symlink, or a chain of them, is
  watched where it points.
- The directory that holds each link is watched too, so pointing a link elsewhere (`ln -sfn profiles/home conf.d`) applies
  the files it points to now.
- A link to a file or a directory that does not exist yet is watched for it.
- The directories above where a link points are watched too, so replacing one of them (renaming `profiles` and making a new
  `profiles/work`) applies the new files.

A reload applies the new document like this:

- A setting you delete is back to its default. Two things do not go back: `input.keyboard` and `input-sources` keep what the
  seat has until you set a value, and a setting that is read only when a process starts changes at the next restart. A reload
  that has such a setting to apply says so in a note.
- Some errors leave no document at all. The running configuration stays as it was, and `gnoblinctl config reload` prints
  the error with its file, line and column and exits 1. These are:
    - reading: a syntax error, an include that cannot be read, a missing non-optional include, an include cycle, includes
      nested too deep, a malformed `include` line or one inside a section
    - shape:
        - a property or a second argument on a node that has a block, or a property on a list or table such as `output`
        - an entry key that is not a string or a whole number, a table entry with a name and a key, or a table entry with no
          key
        - an entry of a list or table written twice in one stretch of a file, or a list setting written more than once or
          with a block
        - a key and an `id` (or other key field) that both name one entry, a family written with a key and without one, or
          `args` or `key` used beside what they stand for
    - a value that cannot be read into the document: anything but `true` or `false` where a boolean belongs (a quoted
      `"true"`, a number such as `1`, a word such as `"yes"`; a setting whose reference lists `"inherit"` also takes that
      word), a boolean setting with no value, `#null`, a number too large for a setting, a key chord that does not parse,
      or a key written both as a property and as a child
    - a plugin section: a section named `plugins` or `plugin-sections`, a name that is not letters, digits, `-` and `_`, a
      shorthand that is not one `true` or `false`, a section block with a key, an `enabled` that is not `true` or `false`,
      or a `path` that is not a non-empty string
- A section that reads but does not validate (a value out of range, an unknown key, an unknown name) is salvaged, not fatal. At
  login the section is dropped and the rest is used. In a running session the section keeps the value it had in the last
  accepted document (a section that had none is dropped), and the reload exits 0 with a note that names the file, line and
  column of the problem.
- If `config.kdl` cannot be read at login, the session starts from the last document it accepted from the file, else from the
  built-in configuration. The desktop services start from the same document. The files are watched all the same, so
  repairing the file applies it.
- `gnoblinctl config reload` reads these files again whenever the session has a `config.kdl`; see
  [Check and reload](#check-and-reload).

Gnoblin reads no system directory such as `/etc/gnoblin/conf.d` by itself: a package's suggested settings are a file you
include, such as `include "/etc/gnoblin/conf.d/*.kdl"` in `config.kdl`.

## Check and reload

```sh
gnoblinctl config validate      # check the file without a session
gnoblinctl config get           # print what the compositor last accepted
gnoblinctl config reload        # reload now
```

- Saving `config.kdl`, or any file it includes, applies it; see [Reload config.kdl](#reload-config-kdl).
- `gnoblinctl config reload` reads the files again at once. A setting that is read only when a process starts is accepted and
  named in a note, and applies at the next login.
- A failed reload keeps the running configuration, and `gnoblinctl config reload` prints the error with its file, line and
  column.

## The sections

Each section has its own page, with a complete example and the accepted values and default of every setting. **Applies**
says when a change takes effect: **At once** on save or reload, **Next login** when the process that reads it starts again.

| Section               | What it sets                                                            | Applies    | Page                                                                          |
| --------------------- | ----------------------------------------------------------------------- | ---------- | ----------------------------------------------------------------------------- |
| `idle`                | Lock and switch the monitors off after idle time, and lock before sleep | At once    | [Lock screen](/guides/lock-screen#lock-and-blank-after-a-time-without-input)  |
| `shortcuts`           | Keys that run a command                                                 | At once    | [Shortcuts](/guides/shortcuts)                                                |
| `autostart`           | Programs that start with the session                                    | At once    | [Autostart](/guides/autostart)                                                |
| `workspace-switcher`  | The workspaces, their names, layouts and gaps                           | At once    | [Workspaces](/guides/workspaces)                                              |
| `window-state`        | Focus, raising, titlebar clicks and dragging                            | At once    | [Window management](/guides/window-management)                                |
| `safe-areas`          | Which part of a monitor windows use                                     | At once    | [Safe areas](/guides/safe-areas)                                              |
| `layer-rules`         | Blur, opacity and input of bars and docks                               | At once    | [Blur and layer rules](/guides/blur-and-layer-rules#bars-docks-and-launchers) |
| `output-profiles`     | Settings for sets of monitors, as kanshi has them                       | At once    | [Monitors](/guides/monitors#profiles-for-sets-of-monitors)                    |
| `input-devices`       | Settings for one mouse or touchpad                                      | At once    | [Input devices](/guides/input-devices#settings-for-one-device)                |
| `window-management`   | How long an app may leave a ping unanswered                             | At once    | [Window management](/guides/window-management#unresponsive-windows)           |
| `appearance`          | Dark or light, the accent colour, reduced motion                        | At once    | [Appearance](/guides/appearance)                                              |
| `cursor`              | The cursor theme and size                                               | At once    | [Appearance](/guides/appearance#cursor-theme-and-size)                        |
| `accessibility`       | The magnifier and a colour filter                                       | At once    | [Appearance](/guides/appearance#magnifier-and-colour-filter)                  |
| `input`               | Mouse, touchpad, trackball, pointing stick, keyboard                    | At once    | [Input devices](/guides/input-devices)                                        |
| `input-sources`       | Keyboard layouts and input methods                                      | At once    | [Input devices](/guides/input-devices#keyboard-layouts)                       |
| `touchpad-gestures`   | Touchpad swipes and pinches that run a command                          | At once    | [Touchpad gestures](/guides/touchpad-gestures)                                |
| `monitors`, `output`  | Monitor modes, scale, position and mirroring                            | At once    | [Monitors](/guides/monitors)                                                  |
| `compositor`          | Backend, renderer, memory limits                                        | Next login | [Start Gnoblin](/starting-gnoblin#the-compositor-section)                     |
| `xwayland`            | What X11 apps may do                                                    | At once    | [X11 apps](/guides/x11-apps)                                                  |
| `notifications`       | Whether Gnoblin is the notification daemon                              | Next login | [Notifications](/services/notifications)                                      |
| `logging`             | What the session logs and where                                         | Next login | [Logging](/guides/logging)                                                    |
| `dialogs`             | The look of the built-in dialogs                                        | At once    | [Dialogs](/guides/dialogs)                                                    |
| `keyring`, `location` | Desktop services                                                        | Next login | [Desktop services](/guides/desktop-services)                                  |

A top-level node that is none of the compositor's sections is a [plugin section](#plugin-sections). `shortcuts`,
`touchpad-gestures`, `autostart` and `visual-bell` are the blocks of the bundled plugins of those names:

- The plugin reads its block and logs a mistake with its line.
- `shortcuts false`, `touchpad-gestures false` or `autostart false` turns that plugin off.
- `visual-bell` is off until its section exists; see [The visual bell](/starting-gnoblin#the-visual-bell).
- Saving `shortcuts`, `touchpad-gestures` or `visual-bell` reloads that plugin.
- The `autostart` plugin applies a save itself, so a program that runs keeps running.

A plugin section can also be written as properties: `visual-bell type="frame-flash"` is
`visual-bell { type "frame-flash" }`.

## Next: plugins

[Plugins](/plugins) turns the bundled plugins off and adds your own, in the same file.
