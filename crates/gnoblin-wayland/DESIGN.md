# GPU memory

The compositor publishes, for each output, how many bytes its renderer and its capture path hold, and it holds the
session to a memory budget. The numbers exist so that memory growth can be attributed to an allocator instead of guessed
at. The budget exists so that memory cannot grow without bound: one client must not be able to take the session down.

`src/gpu_memory.rs` measures, evicts and refuses; `src/gpu_memory/ledger.rs` is the one place a request is decided.

## The numbers

Each `screen` node carries `gpu_memory_{target,scratch,staging,views,capture}_bytes` and their sum `gpu_memory_bytes`,
and, for the session as a whole (the same on every screen, because the tree has no session node),
`gpu_memory_clients_bytes`, `gpu_memory_budget_bytes`, `gpu_memory_refused_total` and `gpu_memory_evicted_total`. A
plugin reads the same values as the `gpu_memory` record of an `Output`. They are published at most once a second and
announced only when a value changes, so a quiet desktop does not wake for them.

| Field     | What holds the bytes                                                                                                  |
| --------- | --------------------------------------------------------------------------------------------------------------------- |
| `target`  | The output-sized colour target with its depth buffer, and the copy a supersampled output is averaged down into.       |
| `scratch` | The blur scratch targets and the pixels kept under the cursor.                                                        |
| `staging` | Host-visible upload and readback buffers (Vulkan), or the snapshot of each client buffer the software renderer draws. |
| `views`   | The pictures of the Views drawn on the GPU.                                                                           |
| `capture` | The last presented frame, kept only while a screencopy, image copy or screen cast reads it.                           |
| `clients` | The bytes of every client's live buffers, as the budget counts them.                                                  |
| `budget`  | The budget in bytes; 0 when it is off.                                                                                |
| `refused` | Requests refused for passing a bound since the session began: buffers, surfaces and output changes.                   |
| `evicted` | Bytes given back from caches to make room for a client's buffer since the session began.                              |

The renderer numbers are what the compositor asked the driver for: width times height times bytes per pixel. A driver
that pads or tiles holds at least this much. The driver's private memory and a client's own memory are not counted. On a
real GPU, compare `gpu_memory_bytes` with the `drm-memory-*` counters of `/proc/PID/fdinfo`; the gap is what this does
not see.

On DRM, each output also counts its scan-out slots (`slots * width * height * 4`) as `target`, because the kernel scans
one out and the budget must never take it back. The renderer the device keeps for reading View pictures and importing
client buffers serves every output and is counted once, on the first.

## The budget

| Setting                              | Default | Bounds                                                                                   |
| ------------------------------------ | ------- | ---------------------------------------------------------------------------------------- |
| `compositor.gpu-memory-budget-mib`   | 6144    | Everything: the clients' live buffers, what every renderer holds and what capture keeps. |
| `compositor.client-memory-limit-mib` | 2048    | The live buffers of one client.                                                          |
| `compositor.client-surface-limit`    | 4096    | The live surfaces of one client (toplevels, popups, subsurfaces and cursors all count).  |

A value of 0 turns a bound off. They are read at start. The budget is well under the 31 GiB that once ran a session out
of memory and above what a desktop of several 4K clients holds. A client may use a third of it, so neither one client
nor two can take the session, and it can still hold several of the largest buffer the compositor accepts (2^27 pixels,
512 MiB). The surface limit is the per-client window limit; a browser with a hundred tabs holds a few thousand surfaces,
and each costs a record its bytes do not show. `MAX_WINDOWS` (256, `gnoblin-wm-api`) stays the session's cap on managed
windows.

### What a client is counted for

- A shared-memory buffer is `stride * height`, the part of its pool it exposes. The pool is not counted: it is a sparse
  mapping the client controls, and the texture made from a buffer is the same pixels, counted once.
- A dmabuf is `width * height * bits_per_pixel / 8` from Smithay's format table, 32 bits for an unknown format. The
  compositor cannot ask the driver what the buffer took, so this is a floor: tiling, padding, compression metadata and
  extra planes are not seen.
- A dmabuf is counted where the loop imports it (the backend is held there), after the budget is asked, and recorded
  only if the importer accepted it. A refused buffer is never in the account.
- A shared-memory buffer and a surface are decided at the request (`src/request_guard.rs`), before Smithay makes the
  object, and recorded once it exists, so a request Smithay rejects leaves nothing behind. `Dispatch::destroyed` gives
  it back, which a disconnect runs for every object.

### At the bound

A client past its own limit is refused. For the aggregate, the ledger first counts what could be given back
(`Footprint::releasable`) and admits the request if that covers the excess. The loop then gives back, cheapest to remake
first and only as far as needed:

1. the frame a capture left in the turn it ended;
2. the View pictures (`Backend::release_views`), never while the session is locked;
3. the blur scratch and the software renderer's per-layer snapshots (`Backend::release_scratch`).

Eviction is driven by a request, never by the session merely being over budget, so a session at its budget does not
repaint in a loop. Never given back: the output target, what a frame in flight reads, and a capture frame an open
capture reads. A capture is never refused by the budget; its client's own buffers are.

A request that still does not fit ends that client's connection with `wl_display.error.no_memory` and a message that
names the bytes, and is logged at warn with `area = "memory"` and the client's pid. The compositor and every other
client go on. A mode or supersample change whose target would pass the budget is refused by name (`memory: ...`) after
caches are given back, and the output keeps what it had.

An ended client's objects are destroyed, and given back to the ledger, when its connection is closed. A client that
holds the connection open and silent keeps counted what it still holds; its refused request was never counted.

### Reading the telemetry

- `refused` rising: clients are being ended or output changes refused. The `no_memory` warning names the pid.
- `evicted` rising with `refused` at 0: the budget is working; caches were given back for clients that fit.
- `clients` near `budget`: the clients are the memory. A large `total` too means the renderers and capture are.
- `clients` far below the resident set: the growth is not in what the budget counts; compare `drm-memory-*` and the
  heap.

## Other bounds

- A buffer of more than 16384 pixels on an edge or 2^27 pixels is refused when the client creates it
  (`wl_shm.invalid_stride`, `zwp_linux_buffer_params_v1.invalid_dimensions`).
- At most 8 screenshot requests wait for the loop.
- The Vulkan renderer gives back its staging and readback buffers after each frame down to what one steady frame needs.
  Its images for a plugin's shader pass live for one frame, and its shader pipelines are at most 64, least recently used
  out.
- The GLES renderer deletes the textures it imported for a frame when the frame is drawn. Smithay's GLES renderer used
  without its frame API leaks every imported texture, which is why this is explicit.
- Not bounded by the budget: `wl_shm_pool` objects (bounded by the descriptor limit) and idle connections.

## Vulkan on lavapipe

On a machine whose only Vulkan device is lavapipe, the Vulkan renderer makes the process grow by about 0.8 MiB a frame.
The growth is the driver's: every leaked allocation is on lavapipe's own thread, and a loop outside the renderer
(`gnoblin-render-vulkan/src/driver_probe.rs`) grows only when it draws with the shared fragment stage's corner coverage.
There is nothing in the renderer to fix. Do not run the Vulkan renderer on lavapipe for a long session.
