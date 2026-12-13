# Hooks and plugin protocols

A hook is plugin code the compositor runs on its own thread, inside its input, pick or frame path, before it decides.
Every other callback runs on the plugin host, a turn later. The hooks are in `gnoblin::hooks` and are registered on
`g.host()`.

| Registration                              | Runs                                                                 | Budget |
| ----------------------------------------- | -------------------------------------------------------------------- | ------ |
| `input_filter(priority, f)`               | for each input event and each device joining or leaving the seat     | 1 ms   |
| `hit_test(priority, f)`                   | each time the compositor asks what takes the pointer at a point      | 1 ms   |
| `frame_hook(output, f)`                   | before each frame of an output is composed and after it is presented | 2 ms   |
| `serve_protocol(xml, global, version, f)` | for each bind, request and destroyed object of the protocol          | 2 ms   |

Each registration returns a `Subscription` and ends with the plugin's generation: a reload or turning the plugin off
removes the hook, after a call of it that is running returns. A hook of a generation that is still starting runs from
the moment the generation takes over.

## Time and failure

A hook blocks the compositor while it runs. A slow hook delays every frame and every key, and a hook that hangs or
crashes hangs or crashes the session: native code cannot be stopped.

Each call is timed, and one longer than its budget is logged as a warning with the plugin's name, at most once a second
per hook, with the count of overruns since the last line. A hook that panics is caught: an input filter's event goes on
unchanged by it and without what it injected.

On the compositor's thread a hook may log, post work to the plugin thread (`g.host().poster()`), use its
`ProtocolSender` and use a frame's `FrameWriter`. Every other call of the plugin API fails there.

## Input filters

A filter sees each event before the lock screen, grabs, shortcuts and clients, so it sees a password's keys too.
Filters run in ascending priority, then in the plugins' load order, then in the order they were registered, and each
sees the event as the filters before it left it.

| `InputKind`                                   | Fields                                                                                     |
| --------------------------------------------- | ------------------------------------------------------------------------------------------ |
| `Key`                                         | `code` (evdev), `state` 1 pressed or 0 released, `keysym` what the keymap makes it         |
| `PointerButton`                               | `code` (evdev), `state` 1 pressed or 0 released                                            |
| `PointerMotion`                               | `x`, `y` on `output`, in logical pixels                                                    |
| `PointerMotionRelative`                       | `x`, `y` in logical pixels                                                                 |
| `PointerAxis`                                 | `x`, `y` in 1/120 of a wheel step                                                          |
| `PointerScroll`                               | a virtual pointer's frame: `x`, `y` in pixels, `source`, `flags`, `steps_x`, `steps_y`     |
| `Touch`                                       | `code` the slot, `state` a `TouchState`, `x`, `y` on `output`                              |
| `GestureSwipe`, `GesturePinch`, `GestureHold` | `code` the finger count, `state` a `GestureState`, `x`, `y`, a pinch's `scale` and `angle` |
| `TabletToolIn` to `TabletToolButton`          | a tablet tool: `tool` its serial, `x`, `y`, `pressure`, `code`, `state`                    |
| `TabletPad`                                   | a pad's button, ring or strip: a filter may drop it, a change to it is ignored             |
| `DeviceAdded`                                 | `device`, `name`, and `code` the `device_caps` bits                                        |
| `DeviceRemoved`                               | `device`                                                                                   |

`device` is the device's number, as its `device` node names it, and zero for virtual input. `time_us` is when the
compositor took the event, on `CLOCK_MONOTONIC`.

`keysym` is the key's symbol (an XKB keysym) on the first level of the seat's active layout: what the keymap makes the
key with no modifier held, such as `0xffeb` for Super_L or `0x61` for the letter a. It is zero for a code the keymap
has no symbol for and for every other kind.

The symbol follows the keymap, which can give a code another symbol:

- an XKB option that moves a modifier, such as `caps:super` or `altwin:swap_alt_win`;
- a virtual keyboard's own keymap.

Each filter is told the symbol of the code it is given, so a filter that changes a key's `code` changes the `keysym` the
next filter sees.

A key's `flags` holds the `key_flags` bits, which the compositor sets:

| Bit                              | Set when                                                                        |
| -------------------------------- | ------------------------------------------------------------------------------- |
| `key_flags::SHORTCUTS_INHIBITED` | the window with the keyboard holds a shortcuts inhibitor, so the key goes to it |

A window holds a shortcuts inhibitor through `zwp_keyboard_shortcuts_inhibitor_v1` while it grabs the keyboard, as a
remote desktop or a virtual machine viewer does. Then the session's shortcuts are off.

A filter that reads keys as a shortcut of its own, such as a tap of Super, should let a key with this bit pass. A
filter that remaps keys, such as Caps Lock to Escape, works the same in that window.

The answer is `Verdict::Pass`, with the event as the filter left it, or `Verdict::Drop`, which no later filter sees.

- A filter may change any field but `time_us`, `tool`, `name`, `keysym` and a key's `flags`, and a changed `kind`
  makes it another event.
- `inject.inject(event)` routes an event right after the one being filtered, whatever the verdict; it meets no filter.
- `InputEvent::key`, `button`, `motion_relative`, `axis`, `scroll` and `gesture` make one.

A device joining or leaving is routed as it came whatever the filters do, because the seat must know its devices. A
filter cannot make up a device event or a tablet event, and an event with a state, source or finger count out of range
is not routed: `inject` fails with the reason.

## Hit tests

`hit_test` is asked what takes the pointer at a point of the layout, in logical pixels: each motion, press, release and
scroll, and each refresh of the pointer's focus. The first test whose answer is not `Hit::Default` decides, in the order
of input filters.

- `Hit::Node(node)` names a window's node or a node of the plugin that holds the tree; any other node counts as
  `Hit::Default`.
- `Hit::Nothing` gives the pointer to nothing.
- Layer surfaces above the windows, such as panels, are picked before the tests are asked, and a locked session asks
  none.

## Frame hooks

`frame_hook` runs for the output named by its connector (`DP-2`), or for every output with `None`. It is told the
`FramePhase` and the frame's timing:

- `sequence`, `time_ns`, `refresh_ns`, `interval_ns`, `draw_ns` and `missed`.

Before a compose the timing is the last presented frame's and `time_ns` is now. Returning `true` before a compose draws
the output's next frame even when nothing on it changed, which keeps a per-frame animation running.

### Set a mesh for the frame

Before a compose, `frame.writer` is `Some(FrameWriter)`; after a presentation it is `None`. The writer works on the
frame about to be composed:

| `FrameWriter`          | Does                                                                                    |
| ---------------------- | --------------------------------------------------------------------------------------- |
| `rect(node)`           | the node's `x`, `y`, `width` and `height` as this frame draws them                      |
| `set_mesh(node, list)` | sets the node's `mesh` for this frame: `[columns, rows, dx, dy, ...]`, or `[]` for flat |

`rect` includes the transactions this frame applies and the point an animated move or resize has reached. Your tree has
them a frame later.

`set_mesh` is checked as a transaction's `set` of `mesh` is, and fails with the reason. The frame draws the mesh with
no frame of lag, and without a transaction, a reply or a turn of the plugin thread.

A mesh set here is the compositor's, not the tree's:

- The frame composed next draws it, and so does each later frame of the output whose hooks set it again.
- The first frame of the output whose hooks do not set it draws the tree's `mesh` again.
- Your tree keeps the `mesh` a transaction last set, as it keeps the target of an animated write.

So set the mesh in every frame of the animation and stop when it ends. Nothing is left behind when your plugin stops or
reloads. A hook that panics loses what it set in that call.

The writer sets `mesh` only. A node's other visual values, such as its opacity, scale and place, animate in the
compositor from one write with a duration ([Animations](/guides/animations)), and a node's place also moves where the
pointer finds it.

## Plugin protocols

`serve_protocol` reads a protocol's XML, as `wayland-scanner` does, and advertises the interface `global` at
`version` (at most the interface's own) while the plugin runs. Every client is offered the global. Of two plugins that
serve one global name, the earlier in load order advertises it, and the later takes over when it ends.

The callback gets a `ProtocolMessage` with these fields:

- `kind`: `Bind`, `Request` or `Destroyed`.
- `client`: the client by number.
- `object`: the object by handle.
- `interface`: its interface.
- `request`, `opcode` and `args`: for a request, its name, opcode and arguments.

A request whose XML type is `destructor` destroys its object after the call.

The callback answers through the `ProtocolSender` it is given, or one from `g.host().protocol_sender()` on any thread.
An event or error sent in the callback goes out when the callback returns, and any other on the compositor's next turn,
in order.

| `ProtocolSender` | Does                                                                                      |
| ---------------- | ----------------------------------------------------------------------------------------- |
| `send`           | sends an event, by its opcode in the XML, with `EventArg`s                                |
| `post_error`     | posts a protocol error on an object, which disconnects its client                         |
| `create`         | makes an object of an interface of the protocol, for the client of `parent`, for an event |

A send that does not fit the interface fails with a reason and sends nothing: an opcode, version, argument count or
kind the event does not have, an object of another client or another interface, or a handle that is gone.

### Objects an event makes

An event whose XML has a `new_id` takes `EventArg::NewId(handle)`. `create(parent, interface)` makes the handle first,
for `parent`'s client and at `parent`'s version. The object exists for the client once an event names it; until then no
event may be sent on it or name it, and each may be named once.

### The compositor's objects

An argument whose XML interface is `wl_surface`, `xdg_toplevel`, `wl_output` or `wl_seat` crosses as the tree node it
is.

- A request gives `Arg::Node`: the window's node for a window's surface (or a sub-surface of it) or toplevel, the
  screen node of an output, the seat node, and `NodeId::NIL` for null or an object that is no node.
- An event takes `EventArg::Node(node)`, and the compositor sends the receiving client's own object of that node: the
  window's surface or toplevel when the window is the client's, the client's `wl_output` of the screen, its `wl_seat`.
- An event that names a node the client has no such object of is not sent, and the log says why.

### The end of a protocol

When the plugin's generation ends, or its subscription ends, the global is removed. On the compositor's next turn
each object of the protocol a client still holds is ended:

- An object whose interface has a destructor event without arguments (`<event type="destructor">`) is sent it, which
  destroys it on both sides.
- A client that holds any other object of the protocol is then disconnected with the protocol error
  `wl_display.error` `implementation` (3), whose message names the plugin and the interface.

The destructor events go out before the errors. A request that reaches an object of the ended protocol is dropped.
Objects made for an event that never went out are forgotten.

A protocol is refused when its XML has a `new_id` that names no interface or one the XML does not declare, a request
that makes an object of its own interface, or requests whose objects make each other in a cycle.
