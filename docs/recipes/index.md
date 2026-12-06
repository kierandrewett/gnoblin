# Recipes

Short examples for common desktop setups. Two of them go in [config.kdl](/guides/configuration-files) and set up the
[bundled plugins](/plugins#bundled-plugins). The others are [plugins](/write-a-plugin) written in Rust: the `src/lib.rs` of a
library that runs beside the bundled plugins. Give it a block in `config.kdl` with its `path`, and it reloads each time you
rebuild it: Gnoblin watches the file of every plugin that is on.

A recipe that does the job of a bundled plugin says which one to turn off.

In `config.kdl`:

- [Complete starter config](/recipes/complete-starter-config): every section of `config.kdl` in one file, to copy and cut
  down.
- [Build a small desktop](/recipes/small-desktop): start a bar, notifications and a wallpaper with the session, and bind a
  launcher and a terminal.

As plugins:

- [Named workspaces](/recipes/named-workspaces): declare stable workspace IDs, route editor windows, and bind keys that show a
  workspace or move a window.
- [Dim unfocused windows](/recipes/dim-unfocused-windows): lower the opacity of windows that are not focused.
- [Draw your own window frames](/recipes/window-frame): replace the bundled titlebar and resize handles with a plugin that
  draws them with any UI library.
- [Dwindle like Hyprland](/recipes/dwindle-like-hyprland): keep a split's direction, preselect where the next window opens,
  rotate and swap splits, pseudotile a window, and bind each to a key.

For one task in depth, see the [guides](/guides/shortcuts).
