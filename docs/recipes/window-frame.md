# Fill a window frame with your own parts

Each example is the `src/lib.rs` of a [plugin](/write-a-plugin): it sets the frame callback of `Decorations`, then
starts the decorations. The [WindowFrame](/reference/std/window-frame) page names every outlet and part. With `watch true`
in its block, rebuilding the plugin reloads it and frames every window again, so a change shows at once.

The plugin draws the frames in place of the bundled `window-frames` plugin, so turn that one off:

```kdl
// ~/.config/gnoblin/config.kdl
window-frames false
my-frames {
    path "~/dev/my-frames/target/debug/libmy_frames.so"
    watch true
}
```

A plugin that never sets a frame callback keeps the stock titlebar. A callback runs for every window: it returns `false`
to leave a window with no frame, and it reads the frame's `server` flag to tell a window the plugin frames from one that
draws its own.

## A bar with the buttons on the left

The window buttons in the traffic-light order, the title in the middle, and a bar you can drag.

```rust
use gnoblin::std::{Decorations, Direction, DragArea, TitleText, WindowButtonName, WindowButtons};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let decorations = Decorations::get(&objects)?;
    decorations.set_frame(move |_, _client, frame| {
        if !frame.server()? {
            return Ok(false);
        }
        let top = frame.top()?.expect("the frame has a top edge");
        top.set_size(34.0)?;
        top.set_fill("#2a2b3c")?;
        // `start` is the left end of the top edge. It is as wide as what it holds.
        let buttons = WindowButtons::new(&objects, &frame, &[WindowButtonName::Close, WindowButtonName::Minimise, WindowButtonName::Maximise])?;
        frame.start()?.expect("the frame has a start").add(&buttons.as_canvas()?)?;
        // `center` takes the rest. A drag area moves the window, and a double click on it does what the seat says.
        let bar = DragArea::new(&objects, &frame)?;
        bar.set_grow(1.0)?;
        bar.set_direction(Direction::Row)?;
        bar.add(&TitleText::new(&objects, &frame)?.as_canvas()?)?;
        frame.center()?.expect("the frame has a center").add(&bar.as_canvas()?)?;
        Ok(true)
    })?;
    decorations.start()?;
    Ok(())
}
```

![Two terminals under dark bars with the close, minimise and maximise buttons at the left and the title beside them](../images/window-frame/window-frame-buttons.png)

The top edge is 34 pixels, so the layouts leave 34 pixels above the content of every window. A node in an outlet reads
the window once a frame, so the title follows a rename and the maximise button follows `maximised`.

## A border and a glow without a titlebar

A 2 pixel ring that follows the focus, and a soft halo behind the window. No edge is touched, so the window keeps its whole
frame and nothing is taken from it.

```rust
use gnoblin::std::{Decorations, FrameBorder, FrameClient, FrameGlow};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let decorations = Decorations::get(&objects)?;
    decorations.set_frame(move |_, _client, frame| {
        // The underlay is behind the window and reaches 24 pixels past it. It takes no room and no pointer.
        let underlay = frame.underlay()?.expect("the frame has an underlay");
        underlay.set_bleed(24.0)?;
        let glow = FrameGlow::new(&objects)?;
        glow.set_color("#000000")?;
        glow.set_strength(0.45)?;
        glow.set_radius(12.0)?;
        underlay.add(&glow.as_canvas()?)?;
        // The overlay is in front of the window and as large as its frame.
        let border = FrameBorder::new(&objects, &frame)?;
        border.set_thickness(2.0)?;
        border.set_radius(12.0)?;
        border.set_color_of(|_: &Gnoblin, client: FrameClient| Ok(if client.focused { "#89b4fa" } else { "#45475a" }.to_string()))?;
        frame.overlay()?.expect("the frame has an overlay").add(&border.as_canvas()?)?;
        Ok(true)
    })?;
    decorations.start()?;
    Ok(())
}
```

![Two terminals with a rounded ring over the edge of each, blue on the focused one, and the soft shadow of the front one falling on the other](../images/window-frame/window-frame-glow.png)

This works for a window that draws its own frame too, because only the two layers are used. Without a titlebar a window
moves with `Super+MouseLeft+Drag`.

## A status strip at the bottom and a dock handle at the side

The stock titlebar on top, a strip under the window that shows its application and size, and a handle on the right that
resizes it.

```rust
use gnoblin::Gnoblin;
use gnoblin::std::{Decorations, FrameClient, ResizeHandle, ResizeSide, Text, Titlebar};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let decorations = Decorations::get(&objects)?;
    decorations.set_frame(move |_, _client, frame| {
        // The stock titlebar fills the top edge, then this callback adds its own outlets.
        if !Titlebar::install(&objects, &frame)? {
            return Ok(false);
        }
        let status = Text::new(&objects)?;
        status.set_grow(1.0)?;
        status.set_size(11.0)?;
        status.set_color("#a6adc8")?;
        let bottom = frame.bottom()?.expect("the frame has a bottom edge");
        bottom.set_size(22.0)?;
        bottom.set_fill("#181825")?;
        bottom.set_padding(4.0)?;
        bottom.set_hide_when(|_: &Gnoblin, window: FrameClient| Ok(window.maximised))?;
        bottom.add(&status.as_canvas()?)?;
        // `on_refresh` runs once a frame, so the text follows the window.
        let id = frame.client()?;
        bottom.set_on_refresh(move |g| {
            if let Some(window) = g.clients()?.get_by_id(&id)? {
                status.set_text(&format!("{}  {:.0} x {:.0}", window.app_id()?, window.width()?, window.height()?))?;
            }
            Ok(())
        })?;
        // The right edge is 12 pixels of frame that belongs to the handle. It is inside the frame, so it takes room.
        let right = frame.right()?.expect("the frame has a right edge");
        right.set_size(12.0)?;
        right.set_fill("#313244")?;
        let handle = ResizeHandle::new(&objects, &frame, ResizeSide::Right)?;
        handle.set_grow(1.0)?;
        right.add(&handle.as_canvas()?)?;
        Ok(true)
    })?;
    decorations.start()?;
    Ok(())
}
```

![Two terminals under the stock titlebar, each with a strip below it that names its application and size and a handle at its right](../images/window-frame/window-frame-strip.png)

The bottom and right edges take their room from the window, so a tiled window is smaller by 22 pixels below and 12 on the
right, and the strip gives its 22 pixels back while the window is maximised.

A window only becomes maximised when something answers its request. The bundled `window-state` plugin starts
[WindowState](/reference/std/window-state) for that, so keep it on.

See [ResizeHandles](/reference/std/resize-handles) for handles that take no room.
