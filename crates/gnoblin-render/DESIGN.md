# The window node

A plugin says exactly what a window is by where it puts nodes: the window is the subtree of its `window` node. Anything
inside that node is the window; anything outside it is not, however it is placed on screen. The scene tree in this crate
holds the window node and enforces its rules, so the rationale lives here.

The window node is the tree node of class `window`. The Rust SDK's `Window` and the object model's `Client` are handles
over it. There is one node per window.

## The model

1. Every managed toplevel (xdg or X11) has exactly one window node. The core makes it when the window first has content.
   A plugin never makes, destroys or re-classes one.
2. The window node has one compositor-made child, the toplevel surface node (class `surface`, role `toplevel`), which
   describes the client's buffer. The client's subsurfaces and popups hang from their protocol parents.
3. The window is the window node's subtree: the node, its own `effects`, the toplevel surface node and everything under
   it, and every node the plugin inserted anywhere under the window node. A frame, titlebar, shadow, border or badge is
   part of the window only when the plugin inserts it under the window node.
4. A core-only plugin writes nothing extra. The core makes the window node and the client's node inside it, so a window
   with no decoration is complete.

```text
root
  window                  core-made; rect = window geometry; the plugin may place and transform it
    surface role=toplevel core-made; the client buffer
      surface role=popup  core-made, under its protocol parent
    buffer "titlebar"     plugin-made, placement frame
    buffer "backdrop"     plugin-made, placement under
    (window.effects: shadow, border; window.corner_radius)
```

## Rules the core enforces

- The core makes the window node and its toplevel surface node together, and destroys them together.
- A plugin cannot make a `window` or a `surface` node: `new window` and `new surface` are refused `not-owner`.
- A plugin cannot move or destroy the toplevel surface node, a subsurface or a popup (`not-owner`), so the client
  surface cannot leave its window.
- A window node cannot be inside another window's subtree and cannot contain one (`window-nested`). Every node therefore
  belongs to at most one window. A dialog is its own window, linked to its parent by `parent_window`.
- The core never inspects plugin nodes to decide what a window is. Identity is the parent chain; there is no
  "represents" property and no marker.

`tests/window_node.rs` holds the refusals; a refused transaction leaves the tree hash unchanged.

## Extent

`window.extent` is the rectangle the window's drawn subtree covers in the window node's own space: the window rectangle,
the room its effects take, and every drawn node under it, including the client's CSD margin and its popups, cut by any
ancestor's `clip`. It is the area a capture of the window has to cover. The window node's own `visible`, `opacity` and
placement transform are not applied, because a capture is the window as it is, not as the plugin now shows it (fading on
a workspace switch, minimised). `window.toplevel_id` is the `ext-foreign-toplevel-list-v1` identifier, so an
out-of-process tree reader can pair a node with its foreign-toplevel handle.

## Reload

The window node and the toplevel surface node are compositor-made and survive every reload. A plugin node inside a
window follows the usual generation rules: a node the new generation adopts stays inside its window with no
re-declaration, because membership is the parent link. What the new generation neither recreates nor adopts leaves; the
worst case is the bare client, which is never hidden by a reload.

## Alternatives rejected

- **The plugin marks a node as the window, and the client stays hidden until it does.** A core-only plugin would need
  boilerplate to see any window, every reload or plugin crash would hide every client, and "outside the node is not the
  window" would become a per-plugin convention.
- **The core node by default, which a plugin may re-point.** Two answers to "what is the window" bring the ambiguity
  back, and capture needs the explicit path anyway.
- **The window node keeps the client's pixels as its own content, with no surface node.** The pixels stay invisible to
  the tree: a plugin cannot put a node between client and frame, cannot hide or clip the client alone, and popups hang
  from a non-node.

## Effect programs

`Pass::Program` (`src/effect.rs`) is the general effect a plugin writes: up to 20 passes of WGSL, each drawn into an offscreen
picture, the last of which is the node's glass. The renderers' own looks move onto it: the built-in backdrop blur is gone
and the bundled `blur` plugin draws it as a program; shadows, borders and corners are next. A plugin has the control
Wayfire's plugins have, without a plugin writing renderer code.

- **One language, WGSL.** naga reads WGSL natively and validates it fully, and the sandbox checks (`gnoblin-render-frame`
  `shader::user`, shared through `Contract`) walk naga's IR. naga writes GLSL ES 3.10 for GLES and SPIR-V for Vulkan, so a
  plugin ships one source. naga's GLSL front end is less complete, which is why the source is not GLSL. The software
  renderer draws no programs: it is the CPU path, and a program there is `unsupported-by-renderer`.
- **The glass slot.** The last pass draws where the built-in backdrop blur drew: below the node's background and content, in the
  node's group, faded with the node and cut to its corners. A program therefore changes what is behind a node without
  taking over how the node itself is drawn, and the corner clip and opacity stay the compositor's.
- **Two inputs a pass.** `first` and `second` cover a single-input chain (a blur) and a mix (a bloom over its source)
  without an array of textures, which the GLSL ES target and the sandbox's read count make awkward. Each is the backdrop,
  the node's own pixels or an earlier pass; a pass cannot read a later one, so the passes are drawn in order once.
- **`pad`.** A blur reads past the node's edge. The pad grows every picture by that much, and the frame's damage grows by
  pad + 8 pixels around a node with a program, so a change that far away redraws it. Without it a partial redraw would
  blur a different neighbourhood from a full one.
- **One key a program.** The slow-shader watchdog counts the time of all the passes under the program's key, a hash of
  its sources, inputs and scales and not of its numbers, so an animated program is one program and the cut-off judges
  what the effect costs a frame, not a pass.
- **Security.** The backdrop is the layers below with every secure layer drawn black, as a user shader's `backdrop` reads
  them. A pass's pictures are read only by later passes, and the last only by the frame: nothing a program computes is
  returned to the plugin, so a program cannot read another client's pixels out of the session.
- **Where it is drawn.** GLES draws the passes as the layer is painted (`gnoblin-render-gles` `effects.rs`). Vulkan plans
  them as images drawn before the frame, as it draws a filter blur (`gnoblin-render-vulkan` `blur.rs`): the backdrop and
  the content into images of the area, each pass into an image of the area at its scale, and the last as the lead draw of
  the node's group.
