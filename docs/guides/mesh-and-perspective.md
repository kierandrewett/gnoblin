# Mesh and perspective

Bend a window with a mesh, and draw windows in 3D with a camera. Plugin code only: `config.kdl` has no settings for
these. Each example below is a whole `src/lib.rs` of a plugin; [Write a plugin](/write-a-plugin) shows how to build it
and load it into your session.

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

- The eye stands where the camera's rectangle fills its view exactly, so a child at depth 0 is drawn at its own size.
- A child with a larger `z` is nearer the eye, and one with a smaller `z` is further away.
- A child turned about its vertical axis draws its far edge smaller.
- A `buffer` whose pixels are all opaque, at full opacity and with square corners, hides what is behind it. The other
  nodes are drawn from the back to the front by their middles, so put a node at least a pixel in front of an opaque
  buffer to show it on that buffer.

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

| Key          | Accepted values                           | Default        | Effect                                                    |
| ------------ | ----------------------------------------- | -------------- | --------------------------------------------------------- |
| `projection` | `perspective`, `orthographic` or `stereo` | `orthographic` | `perspective` makes the camera a space; the others do not |
| `fov`        | Degrees, above `0` and below `180`        | `60`           | The eye's vertical angle                                  |
| `near`       | Logical pixels, above `0` and below `far` | `0.1`          | How near the eye a point is still drawn                   |
| `far`        | Logical pixels, above `near`              | `1000`         | How far from the eye a point is still drawn               |

- A camera with no height, an `fov` outside the range, or a `near` that is not above 0 and below `far` draws its children
  flat.
- Everything in the space is redrawn when anything in it changes.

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

## Next: shaders and programs

[Shaders and programs](/guides/shaders-and-programs) draws your own pixels on a window.
