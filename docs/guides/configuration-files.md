# Configuration files

Gnoblin reads two kinds of file from the config directory, `~/.config/gnoblin`, or `$XDG_CONFIG_HOME/gnoblin` when that
variable is an absolute path:

- `config.kdl` holds settings: the compositor's own sections, such as `input`, `output` and `window-management`, and the
  list of plugins to load. It is data, written in [KDL](https://kdl.dev), and it can include other files.
- A shell file is a program. It runs from top to bottom against live objects such as `gnoblin.input`, `gnoblin.workspaces`
  and `gnoblin.clients`, and what it sets is what the desktop does.

Both are optional. A setting in `config.kdl` wins over the same setting a shell file sets, so `config.kdl` is the place for
what you always want and the shell file is the place for behaviour.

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

A line starts a comment with `//`, and `/-` in front of a node turns the whole node off. Strings are written in double quotes
and booleans as `#true` and `#false`.

Check a file without starting a session:

```sh
gnoblinctl config validate                # your ~/.config/gnoblin/config.kdl, and every file it includes
gnoblinctl config validate ./other.kdl    # one file you name
```

With no file, an absent `config.kdl` is valid: the session starts from the built-in configuration. The check prints each
problem as `file:line:column: text`, and exits 1 when there is an error. A deprecated spelling or a setting no plugin owns is a
warning, and the file still validates.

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
include "~/.config/gnoblin/local.kdl" optional=#true
```

```kdl
// ~/.config/gnoblin/conf.d/10-monitors.kdl
// A drop-in is an ordinary file of sections. Nothing marks it as a fragment.
output "DP-1" {
    scale 1.5
}
```

| Rule            | Behaviour                                                                                            |
| --------------- | ---------------------------------------------------------------------------------------------------- |
| Where           | At the top level only. An `include` inside a section is an error.                                    |
| Paths           | Relative to the file that includes them. `~/` is your home directory. An absolute path works. No `$VARS`. |
| Globs           | `*`, `?` and `[abc]` within one path part, and `**` for any depth.                                   |
| Glob order      | By byte order of the path, so `10-a.kdl` comes before `20-b.kdl`.                                    |
| Hidden files    | A glob never matches a name that starts with `.`, and never matches a directory.                     |
| Empty glob      | Not an error.                                                                                        |
| Missing file    | An error that names the `include` line. With `optional=#true` it is a warning.                       |
| Unreadable file | Always an error, with or without `optional`: permission denied, a directory, text that is not UTF-8. |
| Syntax error    | Always an error, in any file.                                                                        |
| Nesting         | A file may include files. More than 16 levels deep is an error.                                      |
| Cycles          | An error that prints the chain, such as `config.kdl → a.kdl → b.kdl → a.kdl`.                        |
| The same file   | A second include of a file is skipped with a warning that names both lines.                          |

### How sections merge

Files are merged by what they say, whatever the setting means, so `gnoblinctl config validate` and the session read one
document.

- **A block** (`input { ... }`) merges with an earlier block of the same name, setting by setting.
- **A keyed block** (`output "DP-1" { ... }`) merges with the earlier block of the same name and key.
- **A setting** (`scale 1.5`) replaces the earlier setting of that name whole.
- **`reset=#true`** on a block drops everything earlier in it, then applies its own content.
- **`remove=#true`** on a node deletes the earlier node of that name and key.
- A merged node keeps the place where it first appeared.

```kdl
// ~/.config/gnoblin/conf.d/90-laptop.kdl
// Merges with the output "DP-1" above: the mode stays, the scale changes.
output "DP-1" {
    scale 2
}

// Forget everything the files above said inside input, then set only this.
input reset=#true {
    keyboard {
        delay 400
    }
}

// This machine has no second monitor: drop that section.
output "HDMI-A-1" remove=#true
```

Key chords in a node name or a key are written in one form before the merge, so `Shift+Super+1`, `Mod4+Shift+1` and
`Super+Shift+1` are one key.

### Reload

A running session watches `config.kdl`, every file it includes and the directory each glob reads. Saving any of them, an editor's
save-and-rename, or adding a file to a glob's directory applies the new document. A glob over a directory that does not exist
yet watches the nearest directory above it, so creating `conf.d/` counts.

- A setting you delete is back to its default.
- A document with an error anywhere keeps the running configuration. `gnoblinctl config reload` prints the error with its file,
  line and column.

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
3. `plugins` in `config.kdl`: an entry that names an installed shell (`plugins { tiler }`) or `shell path="..."`.
4. A shell file in the config directory.
5. An installed shell in `~/.local/share/gnoblin/shells/`.
6. An installed shell in `gnoblin/shells/` under each `XDG_DATA_DIRS` directory.
7. The packaged default, `<prefix>/share/gnoblin/default-shell/shell.ts`.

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
gnoblinctl check shell.ts       # run a .ts, .py or .js file without a session
gnoblinctl config get           # print what the compositor last accepted
gnoblinctl config reload        # reload now
```

- Saving the file reloads a running TypeScript or Python shell. The shell watches the config directory, so a change to
  any module file in it triggers one reload. `GNOBLIN_JS_WATCH=0` turns that off for a file system that cannot be
  watched.
- A Rust shell reloads when you rebuild its library or run `gnoblinctl shell reload`.
- A reload commits the whole document your files describe, so a statement you delete is back to its default.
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
