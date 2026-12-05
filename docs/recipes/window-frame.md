# Draw your own window frames

Gnoblin draws no window frame. The titlebar and the resize handles come from the bundled `window-frames` plugin, which
renders them with iced and hands the pixels to the compositor. A [plugin](/write-a-plugin) of your own can draw them
instead, with any UI library.

With no plugin drawing frames, windows have none. Gnoblin tells every client that asks (through `xdg-decoration` or
KDE's server-decoration protocol) that the server draws the frame, so foot, Qt and other clients that honour the
protocol draw no frame of their own, and the window's `decoration` is `none`. GTK 3 and GTK 4 apps ask for their own
frame and draw their header bar whatever they are told; that is the app's content. Turning a frames plugin on or off
sends every window the new answer.

Turn the bundled plugin off and load yours. With `watch true` in its block, rebuilding the plugin reloads it:

```kdl
// ~/.config/gnoblin/config.kdl
window-frames false
my-frames {
    path "~/dev/my-frames/target/debug/libmy_frames.so"
    watch true
}
```

## What a frame plugin does

The plugin in `plugins/window-frames` is the starting point. It does four things for every window whose `decoration` is
`server`, so a window that draws its own frame is left alone:

1. It sets the room the window's layout leaves round the content with std `ClientState.inset`. A 28-pixel titlebar leaves
   28 pixels above the content of every window.
2. It renders the titlebar into a picture and shows it as a `buffer` node under the window node. A buffer under a window is
   part of the window's frame, so the window's rounded corners, border and shadow include it. Set its `label` to the title, so
   a screen reader or a test finds it.
3. It answers input on its buffers: a press on the bar starts a move with std `WindowState.begin_move`, and a press on a
   handle starts a resize with `WindowState.begin_resize`.
4. It renders the picture again when the window's title, focus or `buffer_scale` changes.

A border or a glow that should not count as frame is a buffer with `placement` `over` or `under`.

A window only becomes maximised when something answers its request. The bundled `window-state` plugin starts
[WindowState](/reference/std/window-state) for that, so keep it on.
