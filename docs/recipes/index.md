# Recipes

Short examples for common desktop setups. Each recipe gives its example in TypeScript, Python and Rust, and goes in your
[shell file](/guides/configuration-files): `shell.ts` or `shell.py` in `~/.config/gnoblin/`, or the `lib.rs` of a shell library.
A shell file can also import other files of its own.

The file runs top to bottom against live objects, such as `gnoblin.input`, `gnoblin.workspaces` and `gnoblin.clients`. Nothing
is layered under it. A save reloads a running TypeScript or Python shell, and a Rust shell reloads when its library is rebuilt
or when you run `gnoblinctl shell reload`.

- [Complete starter config](/recipes/complete-starter-config): start with a working focus and shortcut setup.
- [Build a small desktop](/recipes/small-desktop): bind a launcher and a terminal, and start a bar with the session.
- [Named workspaces](/recipes/named-workspaces): declare stable workspace IDs, route editor windows, and bind keys that show a
  workspace or move a window.
- [Dim unfocused windows](/recipes/dim-unfocused-windows): lower the opacity of windows that are not focused.
- [Fill a window frame with your own parts](/recipes/window-frame): put the buttons on the left, draw a border and a glow with
  no titlebar, or add a status strip and a resize handle.
- [Dwindle like Hyprland](/recipes/dwindle-like-hyprland): keep a split's direction, preselect where the next window opens,
  rotate and swap splits, pseudotile a window, and bind each to a key.

For one task in depth, see the [guides](/guides/shortcuts).
