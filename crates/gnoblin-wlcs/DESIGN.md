# The wlcs session

Canonical's Wayland Conformance Suite loads `libgnoblin_wlcs.so` and asks it for one compositor per test. Each one is the
shipped `gnoblin` binary as the compositor role, on the headless backend, in a process of its own. The suite therefore
tests the window management a session ships with, and nothing in the compositor stands in for it.

## What a session runs

The harness writes the session's `config.kdl` into a private home (runtime directory, configuration, state, `$HOME`):

| Block or setting                           | Why                                                                                       |
| ------------------------------------------ | ----------------------------------------------------------------------------------------- |
| `pointer-drags`, `window-state`            | Place, focus and drag windows, and answer move and resize requests                        |
| `wlcs-harness` (`plugin/`)                 | Places a window where a test asks; tells the harness the plugins answered                 |
| every other bundled plugin `false`         | The suite tests protocols, not the rest of the desktop                                    |
| `appearance { reduced-motion true }`       | A window is where it is drawn from its first frame                                        |
| `check-alive-timeout 0`                    | The suite's clients answer pings only when a test dispatches them                         |
| `output "HEADLESS-1" { mode "1280x1024" }` | wlcs probes popups below 768 pixels with the pointer, and real input stays on the outputs |

`scripts/wlcs.sh` builds what the session runs (`cargo xtask stage`, then `gnoblin-bin` and `gnoblin-wlcs-plugin`) and
names the directory in `GNOBLIN_WLCS_BUILD_DIR`. The test plugin serves `wlcs_harness_v1` (`protocol/wlcs-harness.xml`);
only this `config.kdl` enables it.

## Input, placement and settling

- **Input** takes a remote desktop's path. The harness grants itself a remote desktop session over the IPC socket, as the
  portal does once the user agreed, and sends pointer, keyboard and touch events as an EI client. A position on no output
  is not sent: EI ends a client that sends one, and no real device can.
- **Placement** (`position_window_absolute`) sends `wlcs_harness_v1.place` on the test client's own connection, through
  its `wl_display` on a private queue, so the surface is that client's. The plugin moves the window through the tree.
- **Settling**: every input call and placement returns once the compositor has applied it and the plugins have answered
  what it sent them (`settle`, four write-and-answer rounds). A client round trip after it sees the outcome.

## Failure modes

| Failure                                      | What the harness does                                                      |
| -------------------------------------------- | -------------------------------------------------------------------------- |
| A file missing from the build directory      | The session does not start; the error names the file and `scripts/wlcs.sh` |
| `gnoblin` ends or does not serve within 30 s | The session does not start; the error carries the end of its log           |
| A settle or an EI sync takes over 10 s       | A line on standard error; the test fails on what it then sees              |
| A position on no output                      | Not sent; a line on standard error; the EI connection stays                |
| The wlcs process crashes                     | The compositor gets SIGKILL with it (`PR_SET_PDEATHSIG`)                   |
| A run's failures need reading                | `GNOBLIN_WLCS_LOGS=DIR` keeps each session's log, once it stopped growing  |

## What differs from an in-process window manager

The plugins answer on the plugin host's thread, after the compositor hears of what a client did. A test that reads the
window manager's answer straight after a client round trip, with no harness call between, can see the state before
it. Examples: the focus that goes back to a window after another closes, and a new window's size configure arriving
after its activation.

Each test starts its own process: the compositor, its plugins and, when the binary is on `PATH`, Xwayland.
`config.kdl` has no setting that turns Xwayland off.
