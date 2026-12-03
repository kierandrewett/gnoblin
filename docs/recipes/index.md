# Recipes

Short examples for common desktop setups. Two of them go in [config.kdl](/guides/configuration-files) and set up the
[built-in desktop](/starting-gnoblin#the-built-in-desktop). The others are
[shell modules](/starting-gnoblin#run-your-own-shell-module) written in Rust: the `src/lib.rs` of a library that replaces the
built-in desktop. A module reloads when its library is rebuilt under `gnoblin --watch`, or when you run
`gnoblinctl shell reload`.

In `config.kdl`:

- [Complete starter config](/recipes/complete-starter-config): every section of `config.kdl` in one file, to copy and cut
  down.
- [Build a small desktop](/recipes/small-desktop): start a bar, notifications and a wallpaper with the session, and bind a
  launcher and a terminal.

As shell modules:

- [Named workspaces](/recipes/named-workspaces): declare stable workspace IDs, route editor windows, and bind keys that show a
  workspace or move a window.
- [Dim unfocused windows](/recipes/dim-unfocused-windows): lower the opacity of windows that are not focused.
- [Fill a window frame with your own parts](/recipes/window-frame): put the buttons on the left, draw a border and a glow with
  no titlebar, or add a status strip and a resize handle.
- [Dwindle like Hyprland](/recipes/dwindle-like-hyprland): keep a split's direction, preselect where the next window opens,
  rotate and swap splits, pseudotile a window, and bind each to a key.

For one task in depth, see the [guides](/guides/shortcuts).
