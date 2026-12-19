# Window rules

A window rule matches windows and says how they open and how they look. Write rules in the `window-rules` block of
[config.kdl](/guides/configuration-files). The bundled `window-rules` plugin reads the block and applies a change when you
save it, without reloading the plugin. A plugin can also apply rules in its own code: see
[Rules in a plugin](#rules-in-a-plugin).

## Write a rule

This opens every Firefox picture-in-picture window small, in the top right corner, above the other windows:

```kdl
// ~/.config/gnoblin/config.kdl
window-rules {
    rule "picture-in-picture" {
        match app-id="firefox" title="Picture-in-Picture"
        size 480 270
        position "70%" 40
        keep-above true
        sticky true
    }
}
```

Each `rule` has a name, in quotes, and a block. The name appears in the log and in error messages. Give each rule its own
name: two `rule` blocks with one name are merged into one rule.

A rule with no `match` matches every window. Rules apply in the order you write them, and for each setting a later rule
replaces an earlier one. Write the rules for every window first and the rules for one app after them:

```kdl
window-rules {
    rule "all" {
        opacity 0.95
    }
    rule "video" {
        match app-id="mpv"
        opacity 1
    }
}
```

## Choose which windows

`match` takes properties, child nodes, or both. These two rules match the same windows:

```kdl
rule "pip" {
    match app-id="firefox" title-regex="^Picture"
}
rule "pip" {
    match {
        app-id "firefox"
        title-regex "^Picture"
    }
}
```

A window matches when all of the tests hold:

| Property        | Value                                  | Matches                                                        |
| --------------- | -------------------------------------- | -------------------------------------------------------------- |
| `app-id`        | Text                                   | The app ID                                                     |
| `title`         | Text                                   | The title                                                      |
| `class`         | Text                                   | The class of an X11 window's `WM_CLASS`; empty for Wayland     |
| `instance`      | Text                                   | The instance of an X11 window's `WM_CLASS`                     |
| `parent-app-id` | Text                                   | The app ID of the window that a dialog belongs to              |
| `type`          | `normal`, `dialog`, `modal`            | Ordinary windows, dialogs (modal ones included), modal dialogs |
| `xwayland`      | `true`, `false`                        | `true` matches X11 windows, `false` Wayland windows            |
| `workspace`     | A workspace ID: text or a whole number | The workspace the window is on                                 |
| `output`        | A connector name, such as `DP-1`       | The output that shows the window's workspace                   |

Text must equal the whole value, with the same capitals. To match a regular expression instead, add `-regex` to a
property that takes text. For example, `title-regex="^Picture"` matches any title that starts with `Picture`:

- A regular expression matches part of the text unless you anchor it with `^` and `$`.
- It uses the [syntax of the Rust regex crate](https://docs.rs/regex/latest/regex/#syntax). Start it with `(?i)` to
  ignore capitals.
- `app-id`, `title`, `parent-app-id`, `class` and `instance` take `-regex`.

To find the values to match:

- **App IDs and titles:** `gnoblinctl window list --json` prints the `app_id` and `title` of every open window.
- **Workspace IDs:** the ID after `workspace` in the [workspace-switcher](/guides/workspaces) block.
  `gnoblinctl workspace list` lists the workspaces.
- **Output names:** `gnoblinctl output list`.
- **An X11 window's class and instance:** Gnoblin has no command that prints them. The X11 tool `xprop WM_CLASS` prints
  them when you click the window, the instance first.

## When a rule applies

Some settings apply when a window opens, and others apply while the window matches.

- **When the window opens:** `float`, `size`, `position`, `centre`, `cascade`, `workspace`, `output`, `focus`,
  `fullscreen` and `maximised` apply once, when the window first appears. They don't apply again later. If the title
  changes, or you move the window, the rule doesn't move it back.
- **While the window matches:** `opacity`, `corner-radius`, `background`, `border`, `shadow`, `keep-above`, `sticky`,
  `decoration` and `idle-inhibit` follow the window. When its title or app ID changes so that the rule matches, the window
  gets the setting. When it stops matching, the window loses it. For `keep-above` and `sticky`, your own choice wins
  over the rule: the window menu's **Always on top**, or a key bound to
  [`window-state::sticky`](/guides/window-management#window-keys).

When you save `config.kdl`, settings that apply while a window matches are applied again to every open window. Settings
that apply when a window opens affect only windows opened after you save, unless the rule says `reapply-on-reload true`:

| Setting             | Accepted values | Default | Effect                                                                           |
| ------------------- | --------------- | ------- | -------------------------------------------------------------------------------- |
| `reapply-on-reload` | `true`, `false` | `false` | `true` applies the rule's open settings, except `focus`, to open windows on save |

The `workspace` and `output` tests are checked when the window opens and when its title or app ID changes, not each time
it moves to another workspace.

## Settings

The settings below have no default. A setting that no matching rule gives leaves that part of the window alone: the
window opens where it would without the rules, and looks the way its app and the other plugins draw it.

Settings applied when the window opens:

| Setting      | Accepted values                                   | Effect                                                    |
| ------------ | ------------------------------------------------- | --------------------------------------------------------- |
| `float`      | `true`, `false`                                   | `true` floats the window; `false` lets the layout tile it |
| `size`       | Two lengths: pixels (`640 360`) or percentages    | The window's size, on its output's work area              |
| `position`   | Two lengths, from the work area's top-left corner | Where the window's top-left corner goes                   |
| `centre`     | `true`, `false`                                   | `true` puts the window in the middle of the work area     |
| `cascade`    | `true`, `false`                                   | `true` moves the window off windows already in that place |
| `workspace`  | A workspace ID: text or a whole number            | Opens the window on that workspace                        |
| `output`     | A connector name, such as `DP-1`                  | Opens the window on the workspace that output shows       |
| `focus`      | `true`, `false`                                   | `true` focuses and raises the window                      |
| `fullscreen` | `true`, `false`                                   | `true` opens the window fullscreen                        |
| `maximised`  | `true`, `false`                                   | `true` opens the window maximised                         |

How these settings combine:

- A length is pixels, a number of at least 0, or a percentage from `"0%"` to `"100%"`, in quotes. The two lengths of
  one setting may mix them.
- In a size or a position, a percentage is a share of the work area: of its width for the first value, of its height for
  the second. The work area is the whole monitor, or what [safe-areas](/guides/safe-areas) leaves of it; a rule does not
  keep a window inside it.
- A rule with a size, a position or `centre true` floats the window, unless it says `float false`.
- `focus false` leaves the keyboard with the window that had it.
- `centre false`, `cascade false`, `fullscreen false` and `maximised false` do nothing alone. In a later rule, each
  cancels an earlier rule's `true`.
- `centre true` wins over a position.
- `cascade true` acts only with `centre true` or a position. Without it, windows centred by one rule open exactly on
  top of each other.
    - If another window on the same output and workspace has its top-left corner or its centre within 32 pixels of the
      new window's, the new window moves 32 pixels down and right, and again until it is clear.
    - If a step would push it past the right or bottom edge of the work area, it starts again 32 pixels from the
      top-left corner.
- A window whose app asks for it to open maximised or fullscreen opens that way. `size`, `position`, `centre` and
  `cascade` leave it alone.
- A workspace or output that doesn't exist is reported in the log, and the window opens where it otherwise would.

To open every window in the middle of the screen, clear of your bars, add these two sections to `config.kdl`. The rule
applies to the windows that open after you save:

```kdl
// ~/.config/gnoblin/config.kdl
window-rules {
    // No `match`, so the rule applies to every window.
    rule "all-windows" {
        centre true  // open in the middle of the work area
        cascade true // step down and right off a window already in that place
    }
}

// Turns on the safe-areas plugin: the work area then leaves out the bars and docks.
safe-areas true
```

![GTK Demo near the top-left corner of the work area, over a foot terminal in the middle, with a top bar and a dock](../images/gnoblin-window-rules-cascade.png)

_foot opened first, in the middle. GTK Demo opened next, centred on the same spot, so it stepped down and right. The next
step would have taken it past the bottom of the work area, so it started again 32 pixels from the area's top-left corner,
below the bar._

![Firefox maximised, filling the work area between the top bar and the dock](../images/gnoblin-window-rules-maximised.png)

_Firefox asked to open maximised. It opened filling the work area between the bar and the dock, and the rule did not
centre it._

Settings applied while the window matches:

| Setting         | Accepted values                               | Effect                                                                    |
| --------------- | --------------------------------------------- | ------------------------------------------------------------------------- |
| `opacity`       | A number from 0 to 1                          | The window's opacity                                                      |
| `corner-radius` | Pixels, a number of at least 0                | Rounds the window's corners                                               |
| `background`    | A colour (`"#202020"`)                        | Fills the window's background                                             |
| `border`        | `width=2 colour="#3584e4"`                    | A border round the window; `colour` is required, `width` is 0 if left out |
| `shadow`        | `x=0 y=8 blur=24 spread=0 colour="#00000055"` | A shadow under the window; `colour` is required, the others are 0         |
| `keep-above`    | `true`, `false`                               | Keeps the window above the other windows of its workspace                 |
| `sticky`        | `true`, `false`                               | Shows the window on every workspace of its output                         |
| `decoration`    | `"none"`, `"default"`                         | `"none"`: no titlebar and no resize handles; `"default"`: the usual frame |
| `idle-inhibit`  | `"open"`, `"focused"`, `"fullscreen"`         | Keeps the session awake while the window is open, focused or fullscreen   |

A colour is `"#rgb"`, `"#rgba"`, `"#rrggbb"` or `"#rrggbbaa"`, in quotes.

The look settings go through the same [style](/guides/window-effects#choose-which-windows) that plugins use. A plugin that
sets the style of one window overrides the rules for that window.

A window with `decoration "none"` gets no frame from the bundled `window-frames` plugin, and the app is still told not to
draw its own titlebar.

A window with `keep-above` stays above the other windows of its workspace. It doesn't stay above windows on other
workspaces. A fullscreen window on the same workspace covers it. When that window leaves fullscreen, the kept-above window
is on top again.

The `window-state` plugin keeps track of which windows are sticky, and the rule tells it. With `window-state false` in
`config.kdl`, `sticky` does nothing, and the log says why.

`keep-above` is the rule's choice. If you turn **Always on top** on or off in the [window menu](/guides/window-menu), your
choice wins for that window from then on: a title change or a saved `config.kdl` doesn't change it back.

## Mistakes

A mistake in the block is written to the session's log as a warning of the `window-rules` plugin, with the file and
line, for example ``config.kdl:6: `opacity`: expected a number from 0 to 1, got 3``. The rule with the mistake is left
out, and the other rules still apply. To read the log, see [Logging](/guides/logging).

## Rules in a plugin

A plugin can apply rules in code: listen for new windows and decide what to do with each one. This maximises every editor
window:

```rust
use gnoblin::{Client, ClientCollection, Gnoblin};
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.clients()?
        .on_added(|_, client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Editor" {
                let _ = client.set_maximised(true);
            }
        })?
        .keep();
    Ok(())
}
```

`on_added` runs when a window opens. It does not run for windows that were already open when the plugin loaded. To react
when a title or app ID changes, use `on_title_changed` and `on_app_id_changed` on the collection.

A window's properties that a rule can test are on the [Client](/reference/core/client) page: `app_id`, `title`, `kind`,
`xwayland`, `x11_class`, `x11_instance` and `parent_window`. The std library adds `workspace` and `output`.

What a plugin can do to a window:

| Action                    | Call                                                                  |
| ------------------------- | --------------------------------------------------------------------- |
| Float, and place          | `client.set_floating(true)`, `client.set_floating_bounds_with(&rect)` |
| Move to a workspace       | `client.move_to_workspace(&workspace)`                                |
| Move to an output         | `client.move_to_output(&output)`                                      |
| Maximise, fullscreen      | `WindowState::get(&objects)?.maximise(&client)`, `enter_fullscreen`   |
| Keep above                | `client.set_keep_above_rule(true)`                                    |
| Hide from screen captures | `client.set_secure(true)`                                             |
| Change the look           | a [style on a selection](/guides/window-effects#choose-which-windows) |

`set_keep_above_rule` is a rule's choice. `client.set_keep_above` is the user's choice, as the window menu's **Always on
top** sets it: once made, it wins over every rule. A window that becomes kept above goes on top at once.

For rules that change how a window looks, set a style on a selection and not a listener: a selection follows the windows
that match it.

To send a window to a workspace, look the workspace up by ID and handle the case where it is missing:

```rust
use gnoblin::{Client, ClientCollection, Gnoblin};
use gnoblin::stdlib::{Workspace, Workspaces};
use gnoblin::stdlib::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let code = Workspace::new(&objects, "code")?;
    Workspaces::get(&objects)?.add(&code)?;
    g.clients()?
        .on_added(move |_, client: Client, _clients: ClientCollection| {
            if client.app_id().unwrap_or_default() == "org.example.Editor" {
                let _ = client.move_to_workspace(&code);
            }
        })?
        .keep();
    Ok(())
}
```

To route several apps to workspaces from one table, see [Named workspaces](/recipes/named-workspaces).

## Focus and raise

The library's focus policy runs only when a plugin starts it with `FocusPolicy::get(&objects)?.start()?`. The bundled
`window-state` plugin starts it. With no plugin starting it, no window takes the keyboard: a new window is not focused and
a click does not move the focus.

The policy follows the [window-state block](/guides/window-management#focus) of `config.kdl`: by default a click
focuses and raises a window, and a window that a launcher started does not take focus from the one you are using.

A plugin that decides focus itself does not start the policy. Turn `window-state` off in `config.kdl` so that only your
plugin moves the keyboard; that also stops `window-state` answering a window's requests to maximise, minimise, go
fullscreen, close, move or resize.

## Next: window effects

[Window effects](/guides/window-effects) sets opacity, corners, shadows and blur on the windows a rule picks.
