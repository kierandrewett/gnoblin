# Mesh and perspective

Bend a window with a mesh, draw windows in 3D with a camera, and scale or turn a node about a point of your choice. Plugin
code only: `config.kdl` has no settings for these. Each example below is a whole `src/lib.rs` of a plugin;
[Write a plugin](/write-a-plugin) shows how to build it and load it into your session.

## Bend a window with a mesh

A window's `mesh` bends it: wobbly windows, a page curl, a ripple. The mesh is a grid of cells over the window, and an
offset in logical pixels for each corner point of the grid. The window's content, titlebar, popups, shadow and border
bend with it as one sheet. To animate it, set it in a [frame hook](#animate-a-mesh-each-frame).

The bundled `wobbly` plugin bends a window while a pointer button drags it, and when it resizes or opens. A window moved with
no pointer button held (a keyboard move, a snap, a slide to another workspace, a window placed as it opens) does not wobble.

This plugin bends the focused window's bottom edge 40 pixels to the right, and straightens it on `Super+B`:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // 1 column, 4 rows: the 2 x 5 grid points row by row, each moved by `[dx, dy]`.
    let mut mesh = vec![1.0, 4.0];
    for row in 0..=4 {
        let dx = 40.0 * f64::from(row) / 4.0;
        mesh.extend([dx, 0.0, dx, 0.0]);
    }
    for window in g.host().windows()? {
        if window.is_focused()? {
            window.set_mesh(&mesh)?;
        }
    }
    // An empty list draws the window flat again.
    g.host().bind("Super+b", |host| -> gnoblin::Result<()> {
        for window in host.windows()? {
            if window.is_focused()? {
                window.set_mesh(&[])?;
            }
        }
        Ok(())
    })?;
    Ok(())
}
```

| `mesh`                         | Means                                                                                               |
| ------------------------------ | --------------------------------------------------------------------------------------------------- |
| `[]`                           | No mesh: the window is a plain rectangle (the default).                                             |
| `[columns, rows, dx, dy, ...]` | 1 to 64 cells a side, then `(columns + 1) x (rows + 1)` offset pairs, row by row from the top-left. |

- An offset is at most 16384 pixels either way. A list of the wrong shape is refused with `bad-value`.
- A list holds at most 4096 numbers, so a mesh has at most about 44 x 44 cells. 8 x 8 is smooth for a wobble.
- A point outside the window, such as a shadow's edge, moves as the nearest point of the window's edge.
- Where the window was and is bent is redrawn when the mesh changes.
- GLES and Vulkan draw a mesh. The software renderer draws the window flat and its `skipped` list names
  `mesh: unsupported-by-renderer`. A blur filter's picture is drawn unbent. A program's glass bends with the window
  but reads what is behind the window where it rests.
- A mesh on a window in 3D bends it on its plane.

### Animate a mesh each frame

A frame hook runs on the compositor's thread just before each frame is composed. Its `frame.writer` sets a window's
`mesh` for that frame, so the bend is drawn in the frame it is computed for, with no transaction. This plugin sways the
bottom edge of every window open when it starts:

```rust
use gnoblin::Gnoblin;
use gnoblin::hooks::FrameInfo;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let windows: Vec<_> = g.host().windows()?.iter().map(|window| window.id()).collect();
    g.host().frame_hook(None, move |frame: &FrameInfo<'_>| {
        // Only a frame about to be composed has a writer.
        let Some(writer) = frame.writer else {
            return false;
        };
        let dx = 20.0 * (frame.time_ns as f64 / 1e9).sin();
        // One cell: the top corners stay, the bottom ones move by dx.
        let mesh = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, dx, 0.0, dx, 0.0];
        for &window in &windows {
            // A window that closed refuses the write; the others still sway.
            let _ = writer.set_mesh(window, &mesh);
        }
        // Draw the next frame too.
        true
    })?;
    Ok(())
}
```

- `writer.rect(window)` is the window's place and size as the same frame draws them, so a bend can follow a move
  that frame makes.
- A mesh set this way lasts while the hook sets it each frame. In the first frame it is not set, the window shows the
  `mesh` your tree holds, flat by default. Your tree never holds the frame's mesh.
- The bundled `wobbly` plugin works this way. [Hooks](/reference/hooks#set-a-mesh-for-the-frame) has the rules.

## Draw in perspective

A `camera` node whose `projection` is `perspective` is a space: the nodes under it are drawn with depth, as an eye in
front of it sees them. The bundled `cube` plugin is built this way.

This plugin shows the focused window again on a card in the middle of the first monitor, turned 30 degrees away:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let space = host.create_node("camera")?;
    space.set("band", "overlay")?;
    for (key, value) in [("width", 1280.0), ("height", 720.0), ("fov", 50.0), ("far", 10000.0)] {
        space.set(key, value)?;
    }
    space.set("projection", "perspective")?;
    host.insert_on_top(&space)?;
    for window in host.windows()? {
        if window.is_focused()? {
            // A `view` draws another node, here the window, as a picture.
            let card = host.create_node("view")?;
            for (key, value) in [("x", 320.0), ("y", 180.0), ("width", 640.0), ("height", 360.0)] {
                card.set(key, value)?;
            }
            // A rotation is in radians: 30 degrees about the vertical axis.
            card.set("rotation", vec![0.0, 30f64.to_radians(), 0.0])?;
            card.set("source", window.id())?;
            // Clear round the window, so its shadow and rounded corners are not on a black box.
            card.set("transparent", true)?;
            card.insert_into(&space, None)?;
        }
    }
    Ok(())
}
```

| Key          | Accepted values                                      | Default        | Effect                                                                                                                                  |
| ------------ | ---------------------------------------------------- | -------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| `band`       | `background`, `bottom`, `normal`, `top` or `overlay` | `normal`       | The layer-shell layer the space is drawn just over; `normal` is with the windows                                                        |
| `width`      | Whole logical pixels, `0` or more                    | `0`            | The space's width; the eye stands in front of its middle                                                                                |
| `height`     | Whole logical pixels, above `0` for `perspective`    | `0`            | The space's height; the eye stands where a child at depth 0 is drawn at its own size                                                    |
| `projection` | `perspective`, `orthographic` or `stereo`            | `orthographic` | `perspective` makes the camera a space; `orthographic` draws flat; `stereo` draws two eyes side by side in a view that names the camera |
| `fov`        | Degrees, above `0` and below `180`                   | `60`           | The eye's vertical angle                                                                                                                |
| `near`       | Logical pixels, above `0` and below `far`            | `0.1`          | How near the eye a point is still drawn                                                                                                 |
| `far`        | Logical pixels, above `near`                         | `1000`         | How far from the eye a point is still drawn                                                                                             |

- A camera with no height, an `fov` outside the range, or a `near` that is not above 0 and below `far` draws its children
  flat.
- The camera's band reaches every node under it, so the card is drawn at `overlay` too. Only a node your plugin made
  takes a band: a write on a window is refused with `not-owner`.
- A node at the `top` band is covered by a fullscreen window as the `top` layer is, and a node at `overlay` is not.
- A size with a fraction, or below 0, is refused with `bad-value`.
- Everything in the space is redrawn when anything in it changes.

### Place a node in the space

Each node under the camera, such as the card, is placed with these keys:

| Key        | Accepted values                      | Default     | Effect                                                                       |
| ---------- | ------------------------------------ | ----------- | ---------------------------------------------------------------------------- |
| `x`        | Logical pixels                       | `0`         | The left edge, from the camera's left edge                                   |
| `y`        | Logical pixels                       | `0`         | The top edge, from the camera's top edge                                     |
| `z`        | Logical pixels                       | `0`         | The depth: a larger `z` is nearer the eye, a smaller one further away        |
| `width`    | Whole logical pixels, `0` or more    | `0`         | The node's width; a view's picture is this wide                              |
| `height`   | Whole logical pixels, `0` or more    | `0`         | The node's height; a view's picture is this high                             |
| `rotation` | Three angles in radians, `[x, y, z]` | `[0, 0, 0]` | Turns the node about its middle; a turn about `y` draws the far edge smaller |

- A `rotation` that is not three numbers is refused with `bad-value`.
- A `buffer` hides what is behind it when its pixels are all opaque, its opacity is 1 and its corners are square. Other
  nodes are sorted by the depth of their middles and painted furthest first, so set a node's `z` at least 1 above an
  opaque buffer to show it on that buffer.

### Show a window on a view

A `view` draws its `source` node, and everything under it, into a picture. A window on a view looks as it does on the
monitor: its titlebar, rounded corners, shadow and border are on the picture, in perspective too, and also while the
window is hidden in its own place.

| Key           | Accepted values          | Default | Effect                                                                                                |
| ------------- | ------------------------ | ------- | ----------------------------------------------------------------------------------------------------- |
| `source`      | A node, such as a window | none    | The node to draw                                                                                      |
| `camera`      | A `camera` node          | none    | The camera to look through; without one, the view shows the source from its top-left corner, unscaled |
| `transparent` | `true` or `false`        | `false` | `true` leaves the picture clear where the source draws nothing; `false` starts it opaque black        |

- To show a window's whole frame, size the view to the window's `extent`, the area its titlebar and shadow reach, and give
  it an orthographic camera centred on that area. The `cube` plugin does this for each window on a face.
- Without `transparent`, a window's shadow and rounded corners sit on a black box.
- A capture of a transparent view reads alpha 0 where the source draws nothing.
- On a monitor with a scale above 1, a view is drawn at that scale, as sharp as the window it shows. A capture of the
  view is still its `width` by `height` in pixels.

## Scale and turn about a point

A node scales and rotates about its centre until `pivot_x` and `pivot_y` say another point. Each is a fraction of the
node's own width or height:

- `0` is the left or top edge, `1` is the right or bottom edge, and `0.5` (the default) is the centre.
- The point stays where it is while the rest of the node scales or turns around it.
- The point follows the node when the node resizes.

This plugin grows the focused window from 80 percent to full size, and the middle of its top edge stays where it is:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    for window in g.host().windows()? {
        if window.is_focused()? {
            // Halfway across, at the top
            window.set("pivot_x", 0.5)?;
            window.set("pivot_y", 0.0)?;
            window.set("scale", vec![0.8, 0.8, 1.0])?;
            // Over a quarter of a second back to full size
            window.set_animated("scale", vec![1.0, 1.0, 1.0], 0.25)?;
        }
    }
    Ok(())
}
```

| Property  | Accepted values                         | Default | Effect                                                       |
| --------- | --------------------------------------- | ------- | ------------------------------------------------------------ |
| `pivot_x` | A number; `0` to `1` is inside the node | `0.5`   | The point `scale` and `rotation` keep still, across the node |
| `pivot_y` | A number; `0` to `1` is inside the node | `0.5`   | The point `scale` and `rotation` keep still, down the node   |

Both animate: a timed write of either tweens it, as a timed write of `scale` does. Every renderer draws a node with its
pivot, and a click or touch lands where the pivot put the node.

## Next: shaders and programs

[Shaders and programs](/guides/shaders-and-programs) draws your own pixels on a window.
