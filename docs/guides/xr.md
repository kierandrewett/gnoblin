# XR

XR mode shows your Gnoblin windows in a headset. Each window is a flat panel hanging in a room round you. You look at a panel
and point at it with a controller to move the pointer over that window, click it and scroll it.

Gnoblin draws every panel itself, with the frame, the shadow and the effects you see on a monitor. A separate program,
`gnoblin-xr`, copies each panel into an OpenXR session and tells the OpenXR runtime where to put it. The runtime, such as
Monado or WiVRn, places the panels and shows them in the headset.

## Start XR mode

XR mode is off. The guardian starts `gnoblin-xr` only when you opt in:

1. Set `GNOBLIN_XR=1` in the environment the guardian is started with. Any other value leaves it off. It is an environment
   variable because the guardian starts before the shell reads its configuration.
2. Have `gnoblin-xr` installed. The guardian looks for it beside `gnoblin`, in the prefix's `libexec`, then on `PATH`. To run a
   build that is not installed, set `GNOBLIN_XR_PROGRAM` to its path. It has no effect without `GNOBLIN_XR=1`.

Release packages do not ship `gnoblin-xr`. A package install has none, and `GNOBLIN_XR=1` logs one warning and starts the
session without it. `cargo xtask dist install` installs it as `libexec/gnoblin-xr` when you built it first with `just dist`.

You need an OpenXR runtime and a Vulkan device with `XR_KHR_vulkan_enable2`. Without a device the program runs a headless
session that plans panels and drives the pointer but shows nothing.

When the runtime is missing, refuses the session or loses it, `gnoblin-xr` logs the reason once and tries again after 250 ms,
doubling the wait up to 4 s. After a session that stayed up for 30 s the wait starts again from 250 ms.

While there is no session the room is taken down, and your windows stay where they were.

If the program itself exits, the guardian restarts it with the same waits. After the fifth failed restart in a row it logs
`[guardian] xr failed after 5 restarts; it is optional, so the session continues without it` and starts it no more. The session
is not reported degraded. Logs are under the `xr` name.

## What you see

The stock shell builds a room when the headset's pointer appears, and removes it when the session ends. The windows are never
moved, so they are still on their workspaces afterwards.

- Every window gets a panel when it maps and loses it when the window is destroyed. Windows from every workspace are in the
  room. A minimised window leaves the room.
- A dialog gets a panel of its own, placed in front of its parent's panel where the dialog sits on the parent, so it moves,
  turns and scales with the parent.
- A `secure` window never gets a panel, and one that turns secure loses it.
- The panels sit on a ring of radius 1.6 m at about eye height, each one facing you and 3 degrees from its neighbours. A
  window of 800 pixels is 0.6 m tall, and a larger window is a larger panel.
- The focused window is at the front and centre, 15% larger and 0.1 m nearer, and the ring turns when the focus moves.
- The ring holds 12 panels. Further windows stack behind it, 0.25 m deeper for each extra turn of 12. Panels reach at most
  150 degrees to each side, and shrink together when wide windows would reach further.

## Controls

The program reads the right-hand controller and sends it to the headset's pointer. Five interaction profiles are supported,
and the runtime picks the one that matches your controller.

| Input     | Controller                                                                   | Sent as                      |
| --------- | ---------------------------------------------------------------------------- | ---------------------------- |
| Aim       | `aim/pose`                                                                   | The pointing ray             |
| Select    | `select/click`, or `trigger/value` on Touch, Touch Plus, Index and Vive      | Left click (`BTN_LEFT`)      |
| Secondary | `menu/click`, `squeeze/value` or `b/click` on Touch, `squeeze/click` on Vive | Right click (`BTN_RIGHT`)    |
| Scroll    | The thumbstick (Touch, Touch Plus, Index) or the trackpad (Vive)             | Vertical and horizontal axes |

- A trigger or grip presses at 75% pull and releases at 25%.
- A press reaches the window 150 ms after it began, unless a shell binding claims it first.
- A thumbstick inside a 15% deadzone does nothing. Past it, the scroll speed grows with the deflection. Push up to scroll up.
- A press goes to the window under the ray and holds the pointer on it, as a mouse button does. A drag keeps following the ray
  on that window's plane until you release the last button. A press over nothing goes nowhere.
- With no tracked controller, the ray leaves your head and points straight ahead, so gaze works.
- Not wired: the thumbstick click, the A, X and Y buttons, the left hand and switching hands.

The stock room also moves a panel with the grip:

| Drag                      | What it does                                         |
| ------------------------- | ---------------------------------------------------- |
| `Grip+Drag`               | The panel follows your hand.                         |
| `Grip+Trigger+Drag`       | Resizes the panel, and asks the client for the size. |
| `Trigger+Thumbstick+Drag` | Turns the panel about its own centre.                |
| `Grip+Thumbstick+Drag`    | Scales the panel, from 0.2 to 3 times.               |

## Choose which windows appear

A shell chooses which windows go into the room with an `accept` function. It runs every frame, so a window comes in when it
starts to say yes. This keeps KeePassXC out of the headset:

::: tabs

```typescript
import { Extensions } from "gnoblin/std";

Extensions.get().configure("xr", { room: true }, (client) => !client.appId.startsWith("org.keepassxc"));
```

```python
from gnoblin.std import Extensions, XROptions

Extensions.get().configure("xr", XROptions(room=True), lambda client: not client.app_id.startswith("org.keepassxc"))
```

```rust
use gnoblin::std::{Extensions, XrClient, XrOptions};
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let options = XrOptions { room: true, layout: None };
    Extensions::get(&objects)?.configure_with(
        "xr",
        &options,
        Some(|_: &Gnoblin, client: XrClient| Ok(!client.app_id.starts_with("org.keepassxc"))),
    )?;
    Ok(())
}
```

:::

The XR classes are part of the std library, so a shell in any language uses the same ones: the room, the panels, the layout,
the drag bindings and the controllers. The reference lists them: [XRSession](/reference/std/xr-session),
[SpatialLayout](/reference/std/spatial-layout) and [XRController](/reference/std/xr-controller).

## Try it without a headset

`scripts/xr-smoke.sh` in the source tree runs the whole stack on a machine with no GPU, seat or headset. It uses the compositor on
its headless backend, two solid-colour Wayland clients, `gnoblin-xr` and Monado with its simulated driver.

It prints `PASS` or `FAIL` for each check and exits non-zero if any failed. It leaves logs and pictures in `/tmp/xr-smoke`. Set
`GNOBLIN_LOG=xr=debug` to log every frame's layers, and `XR_SMOKE_HANDS=1` to give the simulated headset a controller on each
hand.
