# Draw your own window frames

Gnoblin draws no window frame. The titlebar and the resize handles come from the bundled `window-frames` plugin, which
renders them with iced and hands the pixels to the compositor. A [plugin](/write-a-plugin) of your own can draw them
instead, with any UI library.

With no plugin drawing frames, windows have none. Gnoblin tells every client that asks (through `xdg-decoration` or
KDE's server-decoration protocol) that the server draws the frame, so foot, Qt and other clients that honour the
protocol draw no frame of their own, and the window's `decoration` is `none`.

GTK 3 and GTK 4 apps draw their header bar whatever they are told; that is the app's content. Turning a frames plugin on
or off sends every window the new answer.

An X11 client has no protocol to ask with. Its window is `server` while a plugin draws frames, unless its
`_MOTIF_WM_HINTS` ask for no decorations, as GTK and Qt set on a window with its own header bar: that window is `client`.

Turn the bundled plugin off and load yours. Gnoblin watches its file, so rebuilding the plugin reloads it:

```kdl
// ~/.config/gnoblin/config.kdl
window-frames false
my-frames {
    path "~/dev/my-frames/target/debug/libmy_frames.so"
}
```

## What a frame plugin does

The plugin in `plugins/window-frames` is the starting point. It does four things for every window whose `decoration` is
`server`, so a window that draws its own frame is left alone:

1. It sets the room the window's layout leaves round the content with std `ClientState.inset`. A 28-pixel titlebar leaves
   28 pixels above the content of every window.
2. It shows the titlebar as `buffer` nodes under the window node. A buffer under a window is part of the window's frame, so
   the window's rounded corners, border and shadow include it.
    - The bar is one buffer whose picture is one pixel wide. The compositor stretches a buffer's picture over its node, so
      a wider window needs no new picture. Set the bar's `label` to the title, so a screen reader or a test finds it.
    - The title is a buffer of its own, as wide as the title text. Its `input` is false, so a press on it is a press on
      the bar.
    - Each window button is a buffer too.
3. It answers input on its buffers: a press on the bar starts a move with std `WindowState.begin_move`, and a press on a
   handle starts a resize with `WindowState.begin_resize`.
    - A handle that reaches outside the window lies over whatever is beside it. Set its `yield_to_windows` to `true`,
      and it takes a press only where no window would: over another window's content, titlebar or buttons the press is
      that window's, whichever is stacked in front. Over the desktop, a wallpaper or a panel the handle takes it as usual.
      The pointer, touch and a tablet all follow this rule.
4. On a resize it writes only the places of its buffers that changed, and paints nothing. It paints a picture again only
   when what that picture shows changes: the title's text, the window's focus, the `buffer_scale`, or a button's hover. A
   title wider than the room left of the buttons is painted at the width it shows.

A part of the frame that must be as wide or as tall as the window in every frame the compositor draws pins itself to the
window instead of following its size from the plugin. These properties take effect when the plugin writes them:

| Property            | On       | Type                 | Accepted values                         | Default |
| ------------------- | -------- | -------------------- | --------------------------------------- | ------- |
| `pin`               | any node | list of text         | `left`, `top`, `right`, `bottom`        | empty   |
| `pin_offset`        | any node | list of four numbers | `[left, top, right, bottom]`, in pixels | empty   |
| `repaint_on_resize` | `buffer` | `bool`               | `true`, `false`                         | `false` |
| `minimise_target`   | window   | list of four numbers | `[x, y, width, height]`, in pixels      | empty   |

- `pin` names the edges the node keeps to, and `pin_offset` says how far each lies inside the same edge of the window.
    - A node pinned on both edges of an axis has the window's size on that axis, less the offsets. A node pinned on one
      edge keeps its own size on that axis.
    - An empty `pin_offset` is four zeros. A negative number puts an edge outside the window, as a resize handle that
      reaches past it needs. An edge that is not in `pin` ignores its number.
    - A list of another length, or a number that is not finite, is refused with `bad-value`.
- The compositor places a pinned node from the size the window shows, which is the size its client drew, in the frame
  that shows it. A client that has not drawn a new size yet keeps the frame at the old edges, so the bar never trails the
  window by a frame.
- `repaint_on_resize` marks a buffer whose picture depends on the window's size. The window's new size then waits for a
  picture of that size, for 50 ms at most, so the content is never drawn under a bar of another width. A plugin that
  paints no picture in time is waited out, and the compositor logs it. Only a direct child of the window counts.
- A dock sets `minimise_target` to where the window's item is. A list of another length, a number that is not finite, or a
  width or height that is not above 0 is refused with `bad-value`. See
  [minimise and restore](/guides/window-management#minimise-and-restore).

A titlebar as wide as its window, with a 28-pixel buffer above the content, pins both side edges at distance 0:

```rust skip="a fragment of a frame plugin, which needs a running session"
bar.set("placement", "frame")?;
bar.set("y", -28.0)?;
bar.set("height", 28.0)?;
bar.set("pin", Value::Texts(vec!["left".to_owned(), "right".to_owned()]))?;
bar.set("pin_offset", vec![0.0; 4])?;
bar.set("repaint_on_resize", true)?;
```

A border or a glow that should not count as frame is a buffer with `placement` `over` or `under`.

A window only becomes maximised when something answers its request. The bundled `window-state` plugin starts
[WindowState](/reference/std/window-state) for that, so keep it on.
