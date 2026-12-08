# The program-plugin bridge

A program plugin is a plugin that runs as its own process: a Python script, a JavaScript or TypeScript file, a directory
with a `package.json` or a `__main__.py`, any executable with a `#!` line, or a bare executable file (a file with no
extension and an execute bit, which is how a compiled program such as `examples/49-program-rust` is found). It uses the
same plugin API as a native plugin, through the same Rust SDK. This crate is the half of the bridge that runs inside the
program; the other half is `crates/gnoblin-core-impl/src/bridge`, served on the plugin host thread of the compositor.

```text
compositor process                                         program process
plugin host thread                                         plugin thread of the program
  libgnoblin-core: crate::table::API  <── bridge ──>  gnoblin-bridge-client: a GnoblinApi table
  std, every native plugin              socketpair       gnoblin SDK (feature `program`)
                                        (fd 3)           Python (pyo3) or Node (napi-rs) wrap it
```

## Why this shape

- The program carries no copy of `libgnoblin-core`, `libgnoblin-std` or `libgnoblin-services`. Every process-wide
  state of the core (`registry::HOST`, the budget, the provider slots, the one std object model) stays in the
  compositor, where the decisions log requires it to be.
- The SDK's `sys` layer is the only seam. With the `program` feature, `gnoblin_get_api` and the std and services
  entry points come from this crate instead of the installed libraries, so the typed SDK (`Gnoblin`, `Client`,
  `Workspace` and every generated class) runs unchanged.
- The host replays each call against the real table with the program's context. A remote call is checked exactly
  as a local one, and a program's registrations are registrations of its own generation, so they retire with it.

## Versions

The handshake carries the bridge protocol as a major and a minor. The host refuses a different major and names both.
Within one major both sides use the smaller minor. The table's ABI version is the SDK's: a program built against a
newer ABI minor than the core is told the core's table size, as a native plugin is.

## Wire

A frame is a 4-byte little-endian body length, then the body. The first byte of a body is the message tag. Integers
are little-endian, `str` and `bytes` are a `u32` length and the bytes, a list is a `u32` count and its items. A body
over 64 MiB is a protocol error.

| From    | Message                                              | Answer                                                        |
| ------- | ---------------------------------------------------- | ------------------------------------------------------------- |
| program | `Hello { major, minor, name, abi_major, abi_minor }` | `Welcome` or `Refused`                                        |
| host    | `Welcome { minor, ctx, hashes, block }`              |                                                               |
| host    | `Refused { reason }`                                 | the host closes the socket                                    |
| program | `Call { seq, op, args }`                             | `Reply { seq, rc, out, error }`                               |
| program | `Ready { rc, error }`                                | the generation commits                                        |
| program | `Notify { op, args }`                                | none: `log`, `report_panic`, `request_reload`, `request_exit` |
| program | `Answer { token, rc, value }`                        | none                                                          |
| host    | `Invoke { id, kind, token, payload }`                | `Answer` when `token` is not 0                                |
| host    | `Drop { id }`                                        | none                                                          |
| host    | `Config { block }`                                   | none                                                          |
| host    | `Stop`                                               | the program exits with code 0                                 |

- `op` numbers a function of `GnoblinApi` by its field order (`ctx_info` is 0), or a function of a namespace's
  `GnoblinObjectApi` (`OP_OBJECT + namespace * 32 + field`), or a library entry (`object_api` of std or services).
- `Reply.out` is the function's out-parameters, encoded per function. `Reply.error` is the last-error text of the
  library that failed, and for the object protocol the failure as data (`last_error_code`, `last_failure`).
- A value is a tagged `WireVal`: every `VALUE_*` kind, lists and records recursively, the effect records of
  `VALUE_EFFECTS` field by field, a closure as its remote id.

### Handles

`GnoblinCtx`, `GnoblinReg`, `GnoblinPending`, `GnoblinProc`, `GnoblinObj` and node ids cross as the host's own
`u64`s. They already carry their generation (`gnoblin-plugin-host`'s `handle` encoding), so `E_STALE` and
`E_RETIRED` mean on the wire what they mean in process. A program may only `remove` or `cancel` a handle it was given:
the host keeps the set of each program's registrations and pending calls.

### Closures

A callback the program hands over (`on_signal`'s `cb`, a `VALUE_CLOSURE`, an `implement`ed object, an export) gets a
remote id from the program, which keeps `id -> (function, user, drop_user)`. The host registers a proxy with the real
table in its place. When the proxy runs, the host sends `Invoke`; when the host lets go of it, the host sends `Drop`
and the program runs `drop_user`, exactly once. A call that fails adopted nothing: the host frees its proxies without
a `Drop`, and the program forgets the ids without running `drop_user`, because the SDK still owns `user`. A closure
of the program that comes back in a value the host sends (a property read) is sent as its id and runs locally.

### What the host answers when it cannot wait

The host never blocks on a program for long. Each proxy answers as follows:

| Callback                                         | The host answers                                                              | Then                                                       |
| ------------------------------------------------ | ----------------------------------------------------------------------------- | ---------------------------------------------------------- |
| Signals, changes, claims, timers, exits, events  | `E_OK`                                                                        | the program runs it on its next dispatch                   |
| A closure or an implemented method with a value  | The program's answer to this ask, waited for up to 250 ms                     | a late answer is `E_BUSY`, and counts as a missed deadline |
| An export run by a `call` bind or `gnoblinctl`   | Nothing yet                                                                   | the answer goes back when it comes, or `timeout` after 2 s |
| An export run by a native plugin's `export_call` | an error: the call is synchronous                                             |                                                            |

While the host waits for an answer it handles everything else the program sends, its calls into the session above
all, so a method that reads the session before it answers works as it does in a native plugin. An ask made while the
host handles a message of the same program (the program's own call runs its own callback) cannot be answered before
that call's reply, so it is answered at once with the program's last answer for that member, or none.

A late answer is `E_BUSY` with the words "the program plugin did not answer within 250 ms". The library treats it as
an implementation that has no answer yet: std's layout pass keeps the windows where they are and computes the
workspace again on its next turn, so a layout a program implements places a new window with its own answer, never
with an answer computed for the windows before. Three missed deadlines within 30 s, of exports and implemented
methods together, stop the program as hung, as an export's do. A computed binding in a program is not tracked
(`track` is refused): it is asked again only when the host asks.

### Refused for programs

These run plugin code synchronously on the compositor or host thread and cannot cross a process boundary. They return
`E_UNSUPPORTED` with a last error that says a program plugin cannot use them: `hook_input`, `hook_hit_test`,
`hook_frame`, `protocol_serve`, `protocol_send`, `protocol_post_error`, `protocol_create`, `provider_register`,
`set_write_stage` and `track` (clearing either succeeds, as in process), and the unused `tree_link_*` slots.

## Lifecycle

1. `config.kdl` enables the plugin and `gnoblin-plugin-lookup` finds a program artifact.
2. The host makes a socketpair and a staged generation, and starts the program through the session's process table,
   with one end of the pair as fd 3, `GNOBLIN_PLUGIN_FD=3` and `GNOBLIN_PLUGIN_NAME`. The working directory is the
   plugin's directory.
3. `Hello`, then `Welcome`; the program runs its entry function, whose registrations are staged, then sends `Ready`.
4. The host commits: the generation becomes active. `Ready` must come within 5 s.
5. The process ends. After a stop the host asked for, nothing follows. Otherwise the generation retires, so every
   registration goes, and the plugin is `crashed` and starts again after 1 s, 2 s, then 4 s; the third crash within
   30 s is `failed`, until its file changes or its block is edited.
6. A change of the plugin's file (or of any file under its directory, except `__pycache__`, `.venv`,
   `node_modules`, `.git` and `target`) stops the program and starts it again: that is its hot reload. Wayland
   clients belong to the compositor and stay connected.

A stop sends `Stop` and closes the socket; a program still running 2 s later is killed.

## How it can fail

| Failure                                                           | What happens                                                                                                  |
| ----------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| No interpreter (`python3`, `node`) or a bad `#!`                  | The spawn fails: `failed` with the reason, no restart                                                         |
| The program exits before `Hello`, or never says it                | `crashed` when it exits; killed and a strike at the 5 s deadline                                              |
| A different bridge major in `Hello`                               | `Refused` naming both versions; `failed`                                                                      |
| `init` fails in the program                                       | `Ready` carries the error: the generation is abandoned, `crashed`                                             |
| The program crashes or is killed                                  | Its generation retires and every registration goes; back-off restart                                          |
| The program hangs                                                 | Nothing on the host waits for it. Its export calls time out after 2 s; three missed deadlines in 30 s kill it |
| The program stops reading its socket                              | More than 16 MiB waiting to be sent kills it                                                                  |
| The program sends a malformed frame                               | Protocol error: the program is killed and counted as a crash                                                  |
| The program removes or cancels a handle not its own               | `E_STALE`, nothing removed                                                                                    |
| The plugin host thread stalls                                     | Programs stall with it: the bridge is served on that thread                                                   |
| The compositor exits                                              | The socket closes; the program reads end of file and exits                                                    |
| A call from a thread of the program that is not its plugin thread | `E_THREAD`, except `log`, `report_panic`, `request_reload`, `request_exit`, `post` and `wake_fd`              |
| A program calls its own export through `export_call`              | An error at once: the call cannot be answered while it waits                                                  |

## In the program

- One plugin thread: the thread that connected. A call blocks that thread until its `Reply`. Frames that arrive while
  it waits are kept and run by the next `dispatch`, so no callback runs inside a call, as in process.
- `wake_fd` is an epoll set over the socket and an eventfd that `post` and a kept frame signal. A program with an event
  loop of its own (Node's libuv, Python's asyncio) polls it and calls `dispatch(ctx, 0)`.
- `post`, `buf_free`, `value_free`, `set_last_error`, `dispatch` and `wake_fd` never cross the socket.

## How a language SDK plugs in

The Python and Node SDKs are the `gnoblin` crate with the `program` feature, built as a pyo3 or napi-rs module. They
call `gnoblin::program::start`, which connects, runs the entry function and says `Ready`, and then either
`Program::run` (block until stopped) or poll `Program::fd` and call `Program::turn`.
