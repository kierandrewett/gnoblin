# Dwindle like Hyprland

`DwindleLayout` places windows the way Hyprland's dwindle layout does: each new window splits the cell of the focused
window, and a split goes side by side or top to bottom by the shape of its cell. This page lists its options under their
Hyprland names, the actions you bind to keys, and where Gnoblin differs.

The setup is the `src/lib.rs` of a [plugin](/write-a-plugin). Its names are the Hyprland
option names where Hyprland has one: `force_split`, `preserve_split` and so on.

## The setup

```rust
use std::rc::Rc;

use gnoblin::{BindingEvent, InputContext, Gnoblin};
use gnoblin::stdlib::{
    DwindleDirection, DwindleLayout, DwindleLayoutOptions, DwindlePointer, Workspace, WorkspaceOptions, Workspaces,
};
use gnoblin::stdlib::prelude::*;

fn bind_action<E>(
    input: &InputContext,
    trigger: &str,
    mut action: impl FnMut() -> Result<bool, E> + 'static,
) -> gnoblin::Result<()> {
    input.bind_with(
        trigger,
        // An action that fails declines the press, so it goes on to the next binding.
        Some(move |_: &Gnoblin, _event: BindingEvent| Ok(action().unwrap_or(false))),
        None,
    )?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;

    // `pointer: Seat` is what `force_split: ByPointer` and `smart_split` read.
    let dwindle = Rc::new(DwindleLayout::new_with(
        &objects,
        DwindleLayoutOptions {
            gap: Some(8.0),
            preserve_split: Some(true),
            pointer: Some(DwindlePointer::Seat),
            ..Default::default()
        },
    )?);
    let main = Workspace::new_with(
        &objects,
        "main",
        WorkspaceOptions { layout: Some(dwindle.as_layout()?), ..Default::default() },
    )?;
    Workspaces::get(&objects)?.add(&main)?;

    let input = g.input()?.primary()?;

    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+j", move || d.toggle_split())?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Shift+j", move || d.swap_split())?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+r", move || d.rotate_split(90.0))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Shift+r", move || d.rotate_split(-90.0))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+p", move || d.pseudotile())?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Shift+Return", move || d.move_to_root(true))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+equal", move || d.split_ratio(0.05))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+minus", move || d.split_ratio(-0.05))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Alt+Left", move || d.preselect(DwindleDirection::Left).map(|_| true))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Alt+Right", move || d.preselect(DwindleDirection::Right).map(|_| true))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Alt+Up", move || d.preselect(DwindleDirection::Up).map(|_| true))?;
    let d = Rc::clone(&dwindle);
    bind_action(&input, "Super+Alt+Down", move || d.preselect(DwindleDirection::Down).map(|_| true))?;

    Ok(())
}
```

These keys are a suggestion. A trigger that is already bound at the same priority is refused, so pick keys that no other
plugin binds; [Shortcuts](/guides/shortcuts#keys-the-bundled-plugins-bind) lists the bundled plugins' keys.

An action runs on the layout you call it on, and acts on the window that has focus on the workspace that holds the layout.

## Options

Every option is also a property of the layout, so setting it later takes effect at the next compute:
`dwindle.set_preserve_split(false)?`.

The constructor takes the same names as an options struct, `DwindleLayoutOptions`, whose fields are `Option`s, so a field you
leave `None` keeps the library default.

| Option                         | Hyprland                       | Accepted values                                   | Default                   | Meaning                                                                                      |
| ------------------------------ | ------------------------------ | ------------------------------------------------- | ------------------------- | -------------------------------------------------------------------------------------------- |
| `split`                        | none                           | `DwindleSplit::Aspect`, `Horizontal`, `Vertical`  | `Aspect`                  | `Aspect` follows the cell's shape. The others fix the direction of every split.              |
| `ratio`                        | `default_split_ratio`          | `f64`, 0.1 to 0.9                                 | 0.5                       | The first child's share of a split. See [Ratios](#ratios).                                   |
| `gap`                          | none                           | `f64` logical pixels, 0 or more                   | the workspace's inner gap | The gap between tiles.                                                                       |
| `force_split`                  | `force_split`                  | `DwindleForceSplit::ByPointer`, `First`, `Second` | `ByPointer`               | Where the new window goes: the pointer's side of the cell, left or above, or right or below. |
| `preserve_split`               | `preserve_split`               | `bool`                                            | `false`                   | A split keeps the direction it was made with instead of following its cell's shape.          |
| `smart_split`                  | `smart_split`                  | `bool`                                            | `false`                   | The pointer's triangle in the cell chooses the direction and side. Implies `preserve_split`. |
| `smart_resizing`               | `smart_resizing`               | `bool`                                            | `true`                    | A resize drag moves the divider nearest the press; `false` moves both dividers of the tile.  |
| `permanent_direction_override` | `permanent_direction_override` | `bool`                                            | `false`                   | `preselect` stays for every new window until cleared or changed.                             |
| `split_width_multiplier`       | `split_width_multiplier`       | `f64`, 0.1 to 3.0                                 | 1                         | Scales the cell's height in the side-by-side test.                                           |
| `use_active_for_splits`        | `use_active_for_splits`        | `bool`                                            | `true`                    | `true`: a new window splits the focused window. `false`: the window under the pointer.       |
| `split_bias`                   | `split_bias`                   | `DwindleSplitBias::First`, `Opened`               | `First`                   | Which window gets `ratio`: the first (top or left), or the window the new one was opened on. |
| `pointer`                      | the cursor                     | `DwindlePointer::None`, `Seat`, `Fixed`           | `None`                    | No pointer, the seat's pointer, or the point that `pointer_x` and `pointer_y` name.          |
| `pointer_x`, `pointer_y`       | the cursor                     | `f64` logical pixels                              | none                      | The point `DwindlePointer::Fixed` reads.                                                     |

With `DwindlePointer::None`, `DwindleForceSplit::ByPointer` puts the new window second (right or below), `smart_split` does
nothing, and `use_active_for_splits: Some(false)` splits the first window opened. Hyprland's `precise_mouse_move` and
`special_scale_factor` have no counterpart.

### How a split picks its direction

Hyprland does not remember a split's direction: every layout pass reads the cell the split divides.

- A split that follows its cell goes top and bottom when the cell's height times `split_width_multiplier` is above its
  width, and side by side otherwise. A square cell with the default multiplier is side by side.
- With `preserve_split` or `smart_split` the direction is chosen once, when the window opens, by the opposite test: a cell
  is side by side only when its width is above its height times the multiplier, so a square cell opens top and bottom.
- Both rules are read from `DwindleAlgorithm.cpp` on Hyprland's main branch.

The multiplier scales the height, as Hyprland's source does, although its option text calls it a width multiplier. Above 1,
more splits go top and bottom, which keeps a wide monitor from making ever narrower columns.

Closing a window collapses its split, and the remaining windows split by the shape of their new cell.

## Ratios

A Gnoblin `ratio` is the first child's fraction of the split, 0.1 to 0.9. Hyprland's `splitratio` is that fraction times
two, from 0.1 to 1.9, so its default 1.0 is 0.5 here and its 1.2 is 0.6.

- `ratio` and `split_ratio` take the Gnoblin numbers.
- Hyprland's `splitratio -0.4` is `split_ratio(-0.2)`.
- Hyprland's `splitratio 1.2 exact` is `set_split_ratio(0.6)`.
- Hyprland's range reaches 0.05 and 0.95 of the cell; Gnoblin stops at 0.1 and 0.9, as it always has.

A split that a drag or `split_ratio` has set keeps its ratio while windows come and go around it. Splits that nobody set
follow `ratio`.

## Actions

Each action is a method of the layout. Those that act on a window use the window that has focus on the workspace of the
layout. Each returns `Result<bool>`, false when there was nothing to do (no focused window, no split above it), except
`preselect`, which returns `Result<()>`. A successful one makes the workspace compute again.

| Action                | Method                                 | Hyprland layout message | Does                                                                                   |
| --------------------- | -------------------------------------- | ----------------------- | -------------------------------------------------------------------------------------- |
| Toggle the split      | `toggle_split()`                       | `togglesplit`           | Turns the split above the focused window between side by side and top and bottom.      |
| Swap the halves       | `swap_split()`                         | `swapsplit`             | Swaps the two halves of that split.                                                    |
| Rotate the split      | `rotate_split(angle)`                  | `rotatesplit`           | Turns the split clockwise by a multiple of 90 degrees; negative turns the other way.   |
| Preselect a direction | `preselect(DwindleDirection::Left)`    | `preselect`             | Sets where the next window opens: `Left`, `Right`, `Up`, `Down`, or `None` to clear.   |
| Move to root          | `move_to_root(stable)`                 | `movetoroot`            | Makes the focused window a child of the root split. `false` puts it on the other side. |
| Change the ratio      | `split_ratio(amount)`                  | `splitratio`            | Changes the ratio of the split above the focused window by `amount`.                   |
| Set the ratio         | `set_split_ratio(ratio)`               | `splitratio … exact`    | Sets the ratio of that split to `ratio`.                                               |
| Toggle pseudotiling   | `pseudotile(Option<f64>, Option<f64>)` | `window.pseudo`         | Toggles a window keeping its own size, centred in its cell.                            |
| Ask if pseudotiled    | `is_pseudotiled(&client)`              | none                    | Whether a window is pseudotiled.                                                       |

- `toggle_split` and the turn of `rotate_split` need `preserve_split`, as in Hyprland: without it the cell's shape sets the
  direction again at once. `swap_split` and a turn of 180 work either way.
- `preselect` is used once, by the next window that splits a cell; the first window of an empty workspace does not use it.
  The split it makes keeps its direction even without `preserve_split`, which is what Hyprland's documentation says; its
  source recomputes the direction at once, when the window has opened.
- A pseudotiled window keeps the size it had when you toggled it (its `width` and `height` with its frame), held to the
  size of its cell. Give a size to choose one: `pseudotile(Some(800.0), Some(600.0))`.

## Where Gnoblin differs

- Ratios are fractions, as the [Ratios](#ratios) section says.
- `smart_resizing: true` moves one divider, the one nearest the press. Hyprland moves up to two, one for each axis, chosen
  by the nearest corner. With `smart_resizing: false` Gnoblin moves two, as Hyprland does: the split above the window and
  the nearest split of the other direction above it.
- The layout has no pointer unless you give it one, so `DwindleForceSplit::ByPointer` and `smart_split` follow the pointer
  only through `pointer`.
- Gaps are taken off before the ratio, as every Gnoblin tiling layout does: with a gap of 20 on 1000 pixels, a half is 490.

For the layout's place among the others see [Workspaces](/guides/workspaces), and for the drags that resize and swap tiles see
[SwapBinding](/reference/std/swap-binding) and [SplitResizeBinding](/reference/std/split-resize-binding).

## Next: draw your own window frames

[Draw your own window frames](/recipes/window-frame) replaces the bundled titlebars with a plugin of your own.
