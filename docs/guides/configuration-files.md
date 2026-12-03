# Configuration files

Gnoblin reads two kinds of file from the config directory, `~/.config/gnoblin`, or `$XDG_CONFIG_HOME/gnoblin` when that
variable is an absolute path:

- `config.kdl` holds settings: the compositor's own sections, such as `input`, `output` and `window-management`, and sections
  for plugins (see [Plugin sections](#plugin-sections)). It is data, written in [KDL](https://kdl.dev), and it can include
  other files.
- A shell file is a program. It runs from top to bottom against live objects such as `gnoblin.input`, `gnoblin.workspaces`
  and `gnoblin.clients`, and what it sets is what the desktop does.

Both are optional, and they work together:

- A shell can commit a document of its own, and the session lays `config.kdl` over it.
- Each top-level section is replaced whole, not setting by setting. A section `config.kdl` names is entirely `config.kdl`'s,
  and a section it leaves out is the shell's.

So `config.kdl` is the place for what you always want, and the shell file is the place for behaviour.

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

// A section with one setting: focus follows the pointer.
window-management {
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

window-management {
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
- **A setting** (`scale 1.5`) replaces the earlier setting of that name whole.
- **An entry of a list or table**, such as an output, is one entry whichever way it is written: `output "DP-1" { ... }` and
  `output { DP-1 { ... } }` merge with each other like two keyed blocks.
- Writing one entry twice in the same stretch of a file (with no `include` line between the two) is an error, because one of
  them is a mistake. After an `include` line, writing it again applies over what came before.
- A merged node stays where it first appeared, and a message about it names the file and line that wrote it last.

There is no way to delete an earlier node. A thing is turned off with its own setting, which a later file can set, as in
`overview false` for a plugin.

```kdl
// ~/.config/gnoblin/conf.d/90-laptop.kdl
// Merges with the output "DP-1" above: the mode stays, the scale changes.
output "DP-1" {
    scale 2
}

// A later file turns a plugin off.
overview false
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
plugin section. Gnoblin reads it, checks it and keeps it whole in the document, so a mistake in one is reported with its file,
line and column.

Gnoblin does not load plugins from these sections: a plugin section changes nothing about the running desktop. The keys below
are checked, but `path`, `command`, `isolate` and `watch` start and reload nothing.

```kdl
// ~/.config/gnoblin/config.kdl

// `overview false` is the short form of `overview { enabled false }`. Only a plugin section has it: write a compositor
// section as a block, such as `keyring { enabled false }`.
overview false

// A section with settings. The plugin will read its own keys; the five below are Gnoblin's.
dwindle {
    ratio 0.6
}

// A plugin that is not bundled is on when its section exists.
firefox-rules {
    watch true          // reload it when its file changes
}

// A plugin Gnoblin has to be told where to find, or how to start.
my-tiler {
    path "~/dev/my-tiler/target/debug/libmy_tiler.so"
    isolate true        // run it in a child process
}
clock-sync {
    command "uv run clock_sync.py"
}
```

| Key       | Value   | Meaning for the plugin host                          |
| --------- | ------- | ---------------------------------------------------- |
| `enabled` | boolean | `false` turns the plugin off, `true` turns it on     |
| `path`    | string  | The file to load instead of searching for the plugin |
| `command` | string  | The program of a plugin that runs as one             |
| `isolate` | boolean | Run the plugin in a child process                    |
| `watch`   | boolean | Reload the plugin when its file changes              |

Gnoblin checks these keys: a mistake in one is an error that leaves no document (see [Reload config.kdl](#reload-config-kdl)).
Every other key in a plugin section belongs to the plugin and is kept as written. No plugin is bundled, so a section with
no settings of its own is only kept.

A name within two typing mistakes of one of the compositor's sections, such as `cursr`, is a warning that says what you
probably meant. Any other name is accepted without a word, because it may be a plugin the file's reader has never heard of.

## Reload config.kdl

A running session watches each of these directories by itself:

- the directory of `config.kdl` and of every file it includes, and every directory on the way to them
- every directory a glob reads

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
      shorthand that is not one `true` or `false`, a section block with a key, an `enabled`, `isolate` or `watch` that is
      not `true` or `false`, or a `path` or `command` that is not a non-empty string
- A section that reads but does not validate (a value out of range, an unknown key, an unknown name) is salvaged, not fatal. At
  login the section is dropped and the rest is used. In a running session the section keeps the value it had in the last
  accepted document (a section that had none is dropped), and the reload exits 0 with a note that names the file, line and
  column of the problem.
- If `config.kdl` cannot be read at login, the session starts from the last document it accepted from the file, else from the
  last one the shell committed, else from the built-in configuration. The desktop services start from the same document. The
  files are watched all the same, so repairing the file applies it.
- `gnoblinctl config reload` reads these files again whenever the session has a `config.kdl`, and does nothing to the shell file;
  see [Check and reload](#check-and-reload).

## Choose the file

The file name sets the language:

| File       | Language                                            |
| ---------- | --------------------------------------------------- |
| `shell.ts` | TypeScript                                          |
| `shell.py` | Python                                              |
| `shell.so` | A Rust shell library built from your Cargo project. |

`shell.js`, `shell.mjs` and `shell.mts` are accepted too. Two shell files in the config directory are an error, because
nothing says which to run. The start stops and names both.

Gnoblin runs one shell, chosen at start. It takes the first of these that names exactly one shell:

1. The command line: `gnoblin ./shell.ts`, `gnoblin ./shell.py` or `gnoblin --shell NAME`.
2. The `GNOBLIN_SHELL` variable: a path when it has a `/`, else the name of an installed shell. A running compositor does
   not see a variable you set in a terminal.
3. A shell file in the config directory.
4. An installed shell in `~/.local/share/gnoblin/shells/`.
5. An installed shell in `gnoblin/shells/` under each `XDG_DATA_DIRS` directory.
6. The packaged default, `<prefix>/share/gnoblin/default-shell/shell.ts`.

`config.kdl` takes no part in this choice, and no plugin is loaded from it yet (see [Plugin sections](#plugin-sections)).

With no user config, the session runs the stock config. `gnoblin --list-shells` prints the shells Gnoblin can see and the
one that would run. [Start Gnoblin](/starting-gnoblin) shows an example of each place. Gnoblin reads no system directory such
as `/etc/gnoblin/conf.d` by itself: a package's suggested settings are a file you include, such as
`include "/etc/gnoblin/conf.d/*.kdl"` in `config.kdl`.

## Write a starter

```sh
gnoblinctl config init                        # TypeScript: shell.ts and the editor files
gnoblinctl config init --language python      # Python: shell.py
gnoblinctl config init --language rust        # Rust: a Cargo project in ~/.config/gnoblin/rust-shell
```

`--language` takes `typescript` (the default), `python` or `rust`. The starter is the stock desktop as statements, with a comment
on each group.

`config init` never replaces a config. Add `--force` to write over an existing `shell.ts`. A Rust starter is built first, and the
command prints the `cargo build` line and how to make `gnoblin` find the library.

## Check and reload

```sh
gnoblinctl check shell.ts       # run a .ts, .mts, .py, .js or .mjs file without a session
gnoblinctl config get           # print what the compositor last accepted
gnoblinctl config reload        # reload now
```

`gnoblinctl check` takes a `.ts`, `.mts`, `.py`, `.js` or `.mjs` file. It does not check a Rust library (`.so`): the file is read as a
configuration file and refused.

- Saving the file reloads a running TypeScript or Python shell. The shell watches the config directory, so a change to
  any module file in it triggers one reload. `GNOBLIN_JS_WATCH=0` turns that off for a file system that cannot be
  watched.
- A Rust shell reloads when you run `gnoblinctl shell reload` after a rebuild, on every rebuild while
  `gnoblinctl shell watch` runs, or on every rebuild in a session started with `gnoblin --watch`.
- `gnoblinctl config reload` reads `config.kdl` again when the session has one, and that is the whole answer: it does not
  reload the shell, so a shell file change reloads by saving it (above) or by `gnoblinctl shell reload`. A session with no
  `config.kdl` leaves the request to the runtime, which evaluates the shell again and commits the whole document it
  describes, so a statement you delete is back to its default.
- A failed reload keeps the running config, and `gnoblinctl config reload` prints the error with its file, line and column.

## Replace the stock setup

Your shell file replaces the stock setup as a whole. A stock key or workspace you want is a line you keep, and a line you delete
is gone. Later statements run later, so a style set again on the same scope overwrites the earlier one.

A trigger is bound once. A second `bind` of a bound trigger is refused, so bind each key from one file.

Collections accumulate across files. `gnoblin.workspaces.add` and `gnoblin.clients.on("added", ...)` add to what the other
files added.

## Split a config into files

Start with one file. Split it into modules when it is easier to read that way: a module is an ordinary file of the same language
that the shell file imports.

Group statements by the kind of change: `appearance` for styles, `keys` for bindings and `windows` for placement. Put each group
in a function that does its calls, and call the functions from the shell file in the order you want them to run.

::: tabs

```typescript
// keys.ts
export function bindKeys(input: typeof gnoblin.input.primary): void {
    input.bind("Super+Return", () => {
        gnoblin.spawn(["foot"]);
    });
    input.bind("Super+d", () => {
        gnoblin.spawn(["fuzzel"]);
    });
}
```

```python
# keys.py
from gnoblin import gnoblin


def bind_keys():
    @gnoblin.bind("Super+Return")
    def terminal():
        gnoblin.spawn(["foot"])

    @gnoblin.bind("Super+d")
    def launcher():
        gnoblin.spawn(["fuzzel"])
```

```rust
// keys.rs
use gnoblin::Gnoblin;

pub fn bind_keys(g: &Gnoblin) -> gnoblin::Res<()> {
    g.bind("Super+Return", |g| g.spawn(["foot"]))?;
    g.bind("Super+d", |g| g.spawn(["fuzzel"]))?;
    Ok(())
}
```

:::

An `appearance` module that styles windows needs the `gnoblin/std` library, which a TypeScript file loads with
`import "gnoblin/std";`:

::: tabs

```typescript
// appearance.ts
import "gnoblin/std";

export function styleWindows(): void {
    gnoblin.clients.style.cornerRadius = 12;
}
```

```python
# appearance.py
from gnoblin import gnoblin
from gnoblin.std import ClientStyle, CornerRadius


def style_windows():
    style = ClientStyle.of_clients()
    style.corner_radius = CornerRadius(all=12.0)
```

```rust
// appearance.rs
use gnoblin::std::{ClientStyle, CornerRadius};
use gnoblin::std::prelude::*;

pub fn style_windows(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let style = ClientStyle::of_clients(&objects)?;
    style.set_corner_radius(&CornerRadius {
        all: Some(12.0),
        ..CornerRadius::default()
    })?;
    Ok(())
}
```

:::

The shell file imports the modules and calls them:

::: tabs

```typescript skip="the sibling files the import names are not part of this page, so the file does not resolve on its own"
// shell.ts
import { styleWindows } from "./appearance.ts";
import { bindKeys } from "./keys.ts";

styleWindows();
bindKeys(gnoblin.input.primary);
```

```python skip="the sibling files the import names are not part of this page, so the file does not resolve on its own"
# shell.py
from gnoblin import gnoblin
from appearance import style_windows
from keys import bind_keys

style_windows()
bind_keys()
```

```rust skip="the sibling files the import names are not part of this page, so the file does not resolve on its own"
// lib.rs
use gnoblin::Gnoblin;

mod appearance;
mod keys;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    appearance::style_windows(g)?;
    keys::bind_keys(g)?;
    Ok(())
}
```

:::

- A TypeScript path starts with `./` or `../` and names the file with its extension. It resolves under the config
  directory, and a path outside it is refused.
- A Python module in the config directory is imported by its file name, as in `from keys import bind_keys`.
- A Rust module is declared with `mod keys;` and lives in its own file in the crate's `src` directory. A change to any of
  them needs a rebuild before the reload.
- There is no glob. List each file you import.
- A module imported twice runs once.
- An import that does not resolve, a syntax error or a throw in any file fails the load at the line you wrote, in that
  file's own coordinates. The running config stays.

## What a config file can do

A shell file and its modules can use their language's own features and the `gnoblin` object. Three limits apply:

- They cannot read files or run programs while loading. Start a program from a key, or call `spawn` from a function that
  runs after the load.
- The whole load runs inside one time budget, and an endless loop is cut off.
- Each reload evaluates the files again, so a variable does not survive it.
