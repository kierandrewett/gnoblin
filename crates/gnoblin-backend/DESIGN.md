# Backends: headless, nested and DRM

The compositor above the `Backend` trait (`src/lib.rs`) behaves the same on every backend wherever the host protocol or
the hardware can carry the behaviour. What a backend physically cannot do is refused with the typed `BackendError`
answer (`Unsupported`, or the more specific `ModesetDisabled` and `Unpresentable`): never ignored, never emulated. A
nested session does not fake gamma or power, because a host monitor's table and power state are shared by every window
on it; a gamma forward would tint the host's whole monitor. Headless is a virtual display and records gamma and power as
virtual hardware, which is the one deliberate asymmetry.

Headless is `src/headless.rs`, nested is `src/nested/` and DRM is `crates/gnoblin-backend-drm`. Which one a session
drives is decided in `crates/gnoblin-compositor/src/backend_select.rs`.

## Status table

One row per capability, one cell per backend. A cell is `supported`, `refused: <reason>` or `n/a: <reason>`; the note
after the colon says how or why. **The table is the contract and the tests are held to it, not the reverse**: a test
measures what a backend did and fails when the cell says something else, and a row nothing measures fails too.

<!-- backend-status:start -->

| Id                          | Capability                                                                            | Headless                                                  | Nested                                                                                                                                                   | DRM                                                                                                     |
| --------------------------- | ------------------------------------------------------------------------------------- | --------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| `outputs.connect`           | Outputs with a mode and a scale at start                                              | supported                                                 | supported: one per host window                                                                                                                           | supported: fake kernel; one per connected connector                                                     |
| `outputs.hotplug`           | Outputs added and removed while running                                               | supported                                                 | supported: host windows opened and closed at run time                                                                                                    | supported: fake kernel; monitors plugged and unplugged are followed                                     |
| `outputs.modes`             | Modes an output can be driven in, listed                                              | supported: the one virtual mode                           | supported: the host window at the host monitor's rate first, then a mode the configuration chose                                                         | supported: fake kernel; the kernel's list                                                               |
| `outputs.remode`            | Changing an output's mode                                                             | supported: any mode with pixels                           | supported: the configuration's mode wins; the host is asked for a window of exactly those pixels                                                         | supported: fake kernel; listed modes only, and only with GNOBLIN_DRM_MODESET=1                          |
| `outputs.scale`             | Choosing an output's scale                                                            | supported                                                 | supported: the configuration's scale wins; the host's scale is followed while none is set                                                                | supported: fake kernel                                                                                  |
| `outputs.supersample`       | Composing larger than the display and averaging down                                  | supported                                                 | supported: the window needs a whole scale or a host viewport                                                                                             | supported: fake kernel                                                                                  |
| `outputs.transform`         | Turning an output (the `wl_output` transform)                                         | supported: the picture is the frame composed upright      | supported: the frame is attached with a buffer transform, so the host turns it; input is turned back                                                     | supported: the GPU scan-out pass draws the upright frame turned (fake kernel; GLES GBM buffer on a GPU) |
| `outputs.host_scale`        | Following the host's scale                                                            | n/a: there is no host                                     | supported: fractional scale, or the integer scale of the host output (proven on a host that states only that)                                            | n/a: there is no host                                                                                   |
| `render.software`           | The software renderer                                                                 | supported                                                 | supported                                                                                                                                                | refused: scan-out draws with GLES or Vulkan only                                                        |
| `render.gles`               | The OpenGL ES renderer                                                                | supported                                                 | supported                                                                                                                                                | supported: unproven on hardware; needs GBM and EGL on a real GPU                                        |
| `render.vulkan`             | The Vulkan renderer                                                                   | supported                                                 | supported                                                                                                                                                | supported: scan-out through a LINEAR buffer; proven in a virtual machine, unproven on hardware          |
| `render.present`            | One frame drawn and presented                                                         | supported                                                 | supported: after the host asks for a frame; one drawn while it is behind is sent when it answers                                                         | supported: fake kernel; one frame in flight, a change made meanwhile is drawn after it                  |
| `render.readback`           | A frame read back as pixels                                                           | supported                                                 | supported                                                                                                                                                | supported: GLES and Vulkan, from the target before the scan-out copy                                    |
| `render.pixels_equal`       | The same scene gives the same pixels                                                  | supported: the reference                                  | supported: equal to headless within the stated tolerance                                                                                                 | n/a: there is no readback to compare                                                                    |
| `gpu.dmabuf`                | Importing client GPU buffers                                                          | supported: GLES and Vulkan; the software renderer refuses | supported: as headless, the same code                                                                                                                    | supported: unproven on hardware; the GPU imports the buffers                                            |
| `gpu.views`                 | Views drawn on the GPU                                                                | supported: GLES                                           | supported: GLES                                                                                                                                          | supported: unproven on hardware; GLES                                                                   |
| `gpu.footprint`             | The renderer memory reported                                                          | supported                                                 | supported                                                                                                                                                | supported: unproven on hardware; the scan-out buffers and the GLES context are counted                  |
| `input.pointer`             | Pointer motion and buttons                                                            | supported                                                 | supported                                                                                                                                                | supported: fake kernel                                                                                  |
| `input.relative`            | Relative pointer motion                                                               | supported                                                 | supported: while the session holds a pointer lock                                                                                                        | supported: fake kernel                                                                                  |
| `input.axis`                | Scrolling                                                                             | supported                                                 | supported                                                                                                                                                | supported: fake kernel                                                                                  |
| `input.keyboard`            | Keys                                                                                  | supported                                                 | supported                                                                                                                                                | supported: fake kernel                                                                                  |
| `input.touch`               | Touch                                                                                 | supported                                                 | supported                                                                                                                                                | supported: fake kernel                                                                                  |
| `input.devices`             | Devices announced when they join and leave                                            | supported                                                 | supported                                                                                                                                                | supported: fake kernel; device events from libinput are unproven on hardware                            |
| `input.settings`            | Input device settings from the document: speed, tap, scroll, handedness               | supported: recorded per virtual device                    | refused: the host compositor owns the devices and applies its own settings                                                                               | supported: fake libinput devices prove the calls; unproven on hardware                                  |
| `input.touchpad`            | Touchpad swipe and pinch                                                              | supported                                                 | supported: when the host offers pointer gestures; unit tested, the repository's own host sends none to clients                                           | supported: unproven on hardware; gestures come from libinput                                            |
| `input.tablet_tool`         | Tablet tools: proximity, motion with pressure, tilt and distance, the tip and buttons | supported: a synthetic stylus, injected like any input    | supported: where the host offers zwp_tablet_v2                                                                                                           | supported: fake kernel; libinput's tool events through the mapper, unproven on hardware                 |
| `input.tablet_pad`          | Tablet pads: buttons, rings and strips                                                | supported: injected like any input                        | supported: where the host offers zwp_tablet_v2                                                                                                           | refused: the toolkit's libinput source drops pad events, so a pad is not announced                      |
| `input.focus_loss`          | Held keys, buttons and touches released when input is taken away                      | n/a: nothing takes the input away                         | supported: the host's keyboard leave                                                                                                                     | supported: fake kernel; switching away from the session releases held buttons and touches               |
| `input.shortcut_inhibit`    | The host's shortcuts yielded to the session                                           | n/a: the session owns the seat                            | supported: while the window has the keyboard and the host offers it                                                                                      | n/a: the session owns the seat                                                                          |
| `input.pointer_constraints` | Pointer lock and confine for the session's clients                                    | n/a: there is no host pointer                             | supported: the host is asked to lock or confine its pointer where it offers the protocols                                                                | n/a: the compositor itself holds the pointer                                                            |
| `control.gamma`             | Gamma tables                                                                          | supported: a virtual table, recorded                      | refused: a host monitor's table is shared by every window                                                                                                | supported: fake kernel; a table of the wrong size is refused, the write is unproven on hardware         |
| `control.power`             | Output power                                                                          | supported: virtual, recorded                              | refused: a host monitor's power is shared by every window                                                                                                | supported: fake kernel; the write is unproven on hardware                                               |
| `bridge.clipboard`          | Clipboard and primary selection shared with the host                                  | n/a: there is no host                                     | supported: while the window has the host's keyboard; text and images, never a secret, 16 MiB a paste                                                     | n/a: there is no host                                                                                   |
| `bridge.window_identity`    | Window title, app id and icon                                                         | n/a: there is no window                                   | supported: title, app id and icon (xdg_toplevel_icon_v1 where the host offers it)                                                                        | n/a: there is no window                                                                                 |
| `bridge.dmabuf_present`     | Presenting through the host's dmabuf                                                  | n/a: there is no host                                     | supported: through the host's dmabuf when the session draws with GLES, shared memory otherwise; GBM allocation and the GPU copy are unproven on hardware | n/a: there is no host                                                                                   |
| `lifecycle.session_end`     | The person ending the session through the backend's own surface                       | supported: asked for through its control handle           | supported: closing the last window                                                                                                                       | n/a: there is no window to close                                                                        |
| `lifecycle.backend_lost`    | The device or the host going away is reported once                                    | supported                                                 | supported                                                                                                                                                | supported: fake kernel; the GPU being removed                                                           |
| `lifecycle.shutdown`        | Dropping the backend releases what it holds                                           | supported                                                 | supported: the host window goes                                                                                                                          | supported: unproven on hardware; the seat is released                                                   |

<!-- backend-status:end -->

- **supported**: the backend does it.
- **refused**: the backend declines on purpose, always with the typed answer.
- **n/a**: the capability cannot exist for that kind of backend: a window has no DRM master, a virtual display has no
  host.
- **fake kernel** (DRM cells): the decision above the ioctl is proven against a recorder that stands in for the kernel.
- **unproven on hardware**: only a real GPU, seat and display can prove it; the checks are in `CONTRIBUTING.md`, "Verify
  on real hardware".

The table's format is fixed: a table between the two marker comments, an `Id` column first, cells split on `|` with no
escapes (`crates/gnoblin-testkit/src/backend_status.rs`). A note that needs a bar is reworded.

## How the table is held to the code

| Column   | Measured by                                                                                 | What it compares                                                                                |
| -------- | ------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| headless | `gnoblin-wayland/tests/backend_conformance.rs`, `the_status_table_holds_for_headless`       | the same scenarios through the `Backend` trait; software, GLES (llvmpipe) and Vulkan (lavapipe) |
| nested   | the same file, `the_status_table_holds_for_nested`, hosted by this repository's compositor  | the same scenarios, with input and scale driven on the host's seat                              |
| DRM      | `gnoblin-backend-drm/src/conformance.rs`, `the_status_table_holds_for_the_hardware_backend` | the fake kernel, libinput's events through the mapper, the presenter and the hotplug diff       |

Pixels from the software renderer must be equal at every probe, because a solid rectangle on whole pixels has nothing to
anti-alias. A GPU renderer may differ by at most 2 per channel: a float colour rounded to eight bits twice.

## Real hosts

The conformance suite hosts nested on this repository's own compositor, which proves the nested backend against the
protocol and one implementation of it. `scripts/real-host-conformance.sh` (`sway` or `weston`) and
`crates/gnoblin-wayland/tests/real_host.rs` run it against a second implementation. A headless real host can show the
window's size, scale and frame pacing, its title and app id, the integer scale fallback, and the clipboard from the host
to the session. It cannot show tablets, a pointer lock, the dmabuf path, or a copy from the session to the host, which
needs an input device for the serial a copy names. Weston's headless backend offers no `wl_seat`, and a nested session
refuses a host without one.

A host that lacks a protocol (fractional scale, pointer lock, window icons, shortcut inhibition) gets less: the session
still runs and the matching row is what is missing.

## Frame pacing

A client that draws on its frame callbacks animates at the pace the compositor answers them. The host answers a client
when it describes the frame that shows the client's commit, before the draw, so the client has the whole period to draw
the next one (`crates/gnoblin-wayland/src/frame.rs`). Which frames the host describes, and so how often a client is
answered, depends on what clocks the output:

| Output                    | What clocks it                                                                    | A client is answered                                                            |
| ------------------------- | --------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| headless, no viewer       | nothing: `Backend::frame_period` is the period of the mode's refresh              | once per period; the frame itself is drawn when the commit arrives              |
| headless, a devkit viewer | the viewer: an output has one frame on the link until the viewer answers it shown | once per frame the viewer shows                                                 |
| nested                    | the host's frame callback: `render` describes nothing while the last frame waits  | once per frame the host shows                                                   |
| DRM                       | the page flip: no frame is drawn while a flip is in flight                        | when the host describes a frame, which may be before the flip in flight is over |

The DRM row is read from the code and not measured on hardware: `Drm::render` asks the host for a frame on every
iteration and keeps the description until the flip completes, and the host answers its clients when it describes a
changed frame. A client that commits during a flip is answered at once, so it may draw more than once a refresh while
the screen shows the last of its frames.

### The refresh a nested output states, and when its frames were shown

A nested output has no display of its own, so what it states is what its host's display does with the window.

| Backend                   | The output's refresh rate                                                   | A client's feedback time                |
| ------------------------- | --------------------------------------------------------------------------- | --------------------------------------- |
| nested                    | the host output's current mode, else the host's feedback period, else 60 Hz | the host's frame                        |
| headless, a devkit viewer | the monitor of the viewer's window                                          | the desktop's frame, else the send time |
| headless, no viewer       | its mode                                                                    | the time `render` returned              |

- A nested output follows the host output its window is on (`wl_surface.enter` and `leave`).
- A host's feedback gives the frame's time on `CLOCK_MONOTONIC`, sequence, refresh period and flags (`Host::presented`).
- A devkit viewer states the monitor with `ToSession::Refresh` and each frame's time with `ToSession::Presented`.
- The host usually answers a frame callback before it shows the frame, so a nested session has two or three frames in
  flight. `Backend::presentation_depth` frames wait for their report, and the host forgets the oldest when it queues one
  more.
- A report is delivered once every older frame's report is.
- A host with no `wp_presentation`, or one that stamps its feedback on a clock the session cannot read, leaves the frame
  stamped when it was drawn.

## Decisions

- Nested renders offscreen with any renderer and reaches the host through the host's `zwp_linux_dmabuf_v1` when the
  session draws with GLES, and through `wl_shm` after a readback otherwise. Buffers are created with `create`, not
  `create_immed`, so a refusal is a fallback and not a dead connection.
- Nested shares one GPU code path with headless (`src/gpu.rs`): dmabuf offers, GPU views, footprint and texture limits.
- `Backend::capabilities` is one value read from the renderer of the first output (DRM: its probe renderer). Each
  renderer crate states what it draws, so no backend hard-codes effect kinds.
- The last nested window closed is `BackendEvent::SessionEnded`. A lost device or host is `Disconnected`, and the loop
  fails with `LoopError::BackendLost` on any backend; a session never runs on with no output.
- `wl_keyboard.key` is already the evdev code. The nested backend passes it through unchanged.
- Nested releases held keys, buttons and touches when the host takes the keyboard away, so no key sticks.
- Clipboard bridging (`src/selection.rs`) runs only while the window has the host's keyboard, transfers lazily, carries
  text and images but never a secret, and caps a paste at 16 MiB.
- Pointer lock and confinement are forwarded: the loop tells `Backend::pointer_constraint` when a client's constraint
  starts or ends, nested asks the host, and the host's relative motion is delivered only while locked.
- A tablet pad is not announced on DRM, because the libinput source drops pad events.
