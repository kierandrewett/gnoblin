# Contributing to Gnoblin

Gnoblin is a Wayland compositor and session layer written in Rust. It owns window management, input, login integration
and hardware services, then exposes a small interface for plugins and desktops such as Bingux. Desktop widgets belong in the
Bingux repository.

## Development

Install the [Rust workspace prerequisites](#rust-workspace-prerequisites), then build, test and check with `just`, which
holds every recipe CI runs:

```sh
just build             # cargo build --workspace --all-targets
just test              # cargo test --workspace --all-targets
just ci                # everything CI runs: the root workspace, the extension workspace and the core-only build
just script-tests      # the scripts' own tests; they need no build
cargo xtask dist install --prefix PREFIX   # install a release build (just dist PREFIX builds it first)
```

The [scripts map](scripts/README.md) says what each script does and who runs it. The
[testing guide](contributing/testing.md) records which checks need a real seat, hardware or a running private session.

## Website and Worker code

The documentation site (`infra/site`) and the Workers (`infra/repo-index`, `infra/terraform/worker.js`) are JavaScript and
TypeScript. Format and lint a file you change:

```sh
npx --yes prettier@3.9.6 --write path/to/file.ts
pre-commit run eslint --files path/to/file.ts
```

Start each module with a short file header, document public exports, and write comments to explain why a choice is needed rather
than restating the code. A necessary `any` or type assertion needs a one-line comment naming the reason.

## Rust workspace prerequisites

The Rust workspaces (the root workspace and `extensions/gnoblin-xr`) need the compiler that `rust-toolchain.toml` pins
(rustup installs it on first use), `just` and `cargo-deny`, and some system libraries. A bare Ubuntu 24.04 machine has
none of the libraries, and the build stops on the first missing one (`libudev` is the first). Install them with

```sh
scripts/ci-install-system-libraries.sh            # apt-get (Ubuntu, Debian), dnf (Fedora), pacman (Arch), zypper (openSUSE); sudo when not root
scripts/ci-install-system-libraries.sh toolchain  # also the compiler, pkg-config, git, just and Python a bare container lacks
scripts/ci-install-system-libraries.sh wlcs       # also what `scripts/wlcs.sh` builds wlcs with
scripts/ci-install-system-libraries.sh list       # print the package names and install nothing
```

The script is the only list of packages: the jobs in `rust.yml`, `matrix.yml`, `wlcs.yml` and `parity-reference.yml` run
it too, and each entry names the package of every family. The
Ubuntu names, the first column, are what `cargo build` and `cargo test --workspace` need, found by building both
workspaces in a root file system that held only `build-essential`, `pkg-config`, `git`, `curl`, `python3` and `nodejs`:

| Package                                                             | Needed because                                                                                                         |
| ------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `libudev-dev`, `libseat-dev`, `libpipewire-0.3-dev`                 | `libudev-sys`, `libseat-sys` and `libspa-sys` run `pkg-config` for them in their build scripts                         |
| `libwayland-dev`                                                    | `wayland-sys` runs `pkg-config` for `wayland-client` and `wayland-server` unless its `dlopen` feature is on            |
| `libdrm-dev`                                                        | `drm-sys` and smithay's DRM backend run `pkg-config` for `libdrm`                                                      |
| `libclang-dev`                                                      | `libspa-sys` runs bindgen, which opens `libclang.so`                                                                   |
| `libssl-dev`                                                        | `libsqlite3-sys` compiles SQLCipher, which includes `openssl/crypto.h`                                                 |
| `libxkbcommon-dev`, `libpixman-1-dev`, `libinput-dev`, `libgbm-dev` | the linker asks for `-lxkbcommon`, `-lpixman-1`, `-linput` and `-lgbm`; `cargo check` passes without them              |
| `dbus-daemon`                                                       | the compat adapters' and the services' tests start a private bus with it and fail when it is missing                   |
| `pipewire`, `pipewire-bin`                                          | `gnoblin-pipewire-export`, `gnoblin-capture` and the cast tests start a private daemon and `pw-dump`, and fail without |
| `xwayland`                                                          | three `gnoblin-xwayland` unit tests fail without an `Xwayland` on `PATH`; with it the real X11 tests run               |
| `libegl1`                                                           | smithay opens `libEGL.so.1` at run time and panics when it is missing; it pulls in Mesa's software EGL                 |
| `libvulkan1`, `mesa-vulkan-drivers`                                 | the Vulkan renderer's tests skip, silently, without a loader and a device; with lavapipe 38 of them run                |

The tests need no X server and no GPU. Tests that need a render node (`gnoblin-wayland`, `tests/dmabuf_gpu.rs`) print
`skipping` and pass on a machine without one, and so does a driver that takes a dmabuf that is not GPU memory (Mesa's
llvmpipe). The extension workspace needs none of these packages to build. The `wlcs` group is needed only by
`scripts/wlcs.sh`. The XR smoke test (`scripts/xr-smoke.sh`) installs its own packages and is not part of CI on a
hosted runner.

## The core library in the build tree

`gnoblin` links `libgnoblin-core.so.1` (`NEEDED`, once) through a generated stub, so `cargo build -p gnoblin-bin` succeeds on its own and does not build the library: Cargo cannot make a binary wait for a `cdylib`. The library is not optional at run time: the compositor role is `gnoblin_main`, one of its five exports, so the whole compositor (Smithay, the renderers, the compat adapters, the plugin host) is compiled into `libgnoblin_core_impl.so` and not into `gnoblin`, and a launcher without the library cannot run a session. The build order is therefore the library first, the launcher next, plugins last: `cargo xtask stage`, then `cargo build -p gnoblin-bin`, then `cargo build -p <plugin>` (a plugin links the same stub and needs no library to build). The tests of a native plugin (`crates/gnoblin-bin/tests/native_plugin*.rs`) build the examples and the fault fixture themselves into a target directory of their own (`target/tmp/native-plugins`), which needs only the SDK, and run the staged binary; they fail with the loader's message when the library was not staged. `crates/gnoblin-bin/build.rs` gives the binary a run path of `$ORIGIN:$ORIGIN/../lib:$ORIGIN/../lib64`, so the loader looks for the library beside the binary in `target/<profile>/`, where Cargo writes it as `libgnoblin_core_impl.so`. Something has to name it `libgnoblin-core.so.1` there:

- `cargo build --workspace` and any build that writes the `gnoblin-core-impl` library do it themselves: its `build.rs` links `target/<profile>/libgnoblin-core.so.1` to the library Cargo writes. `cargo test` alone builds that crate in test mode and does not write the library, so in a fresh tree the link points at nothing and the tests that load the core stop with `libgnoblin-core.so.1: cannot open shared object file`; `just test` stages first.
- `cargo xtask stage` (`just stage`; `--release` for the release tree) builds `gnoblin-core-impl`, refuses a library `dist-check` would refuse (a missing export, the test driver left in) and makes the SONAME link and the linker link `libgnoblin-core.so`. Run it before `cargo build -p gnoblin-bin` and `cargo test -p gnoblin-bin`, whose integration tests run `target/debug/gnoblin`. Without it the binary stops with the loader's own message, `libgnoblin-core.so.1: cannot open shared object file`. `cargo build -p gnoblin-bin` does not warn about this while it builds: a workspace build reaches the launcher's build script before the core's has named the library, so a warning there would appear on builds that never run the binary.
- The stock session also needs `libgnoblin-std.so.1`, beside the core: the compositor role opens it and std registers the visual settings. `cargo xtask stage` stages it with the core. A tree without it still runs: the session says so once and runs core-only. With std or without it, no window manager is registered unless a plugin is one: `NullWm` places each window at the origin and focuses none. The dialogs are the bundled `system-dialogs` plugin's, not std's; a session without that plugin refuses portal requests `no-ui`. `GNOBLIN_STD_DIR` names another directory to look in first.
- `libgnoblin-services.so.1` is staged the same way and sits beside std, on the core alone. No role opens it: a native plugin that links it (`NEEDED`) has the plugin host open it beside the core before the plugin loads. A tree without it runs every plugin that reads no service. `GNOBLIN_SERVICES_DIR` names another directory to look in first.

```sh
cargo xtask stage && cargo build -p gnoblin-bin && target/debug/gnoblin --version
```

`GNOBLIN_CORE_LIB_DIR=target/debug` links the real library (its linker name is staged too) instead of the stub. `GNOBLIN_RPATH` replaces the run path when `gnoblin` is built, and an empty value leaves none: a distribution package installs under `/usr`, which the loader searches. `just dist-check` builds the workspace, stages, installs into three temporary trees and runs `cargo xtask dist-check` on the build tree and on each (SONAME and exports of the core, `NEEDED` once, no `gnoblin_*` in a plugin, every gnoblin library resolving inside the tree, links, header, `.pc`, manifest, the glibc floor, and `gnoblin --version` run with `LD_LIBRARY_PATH` unset); CI runs it. `xtask/src/dist.rs` has the install layout.

## Build features of the core library

`gnoblin-core-impl` has two build switches, both on by default.

- `drm` is the hardware backend. Without it the build leaves out `gnoblin-backend-drm` and Smithay's udev, libseat and libinput features, so the library links no `libinput`, `libudev` or `libseat`.
- `gles` is the GLES renderer. Without it the build leaves out `gnoblin-render-gles`.
- `drm` implies `gles`, because DRM scan-out draws with GLES only. `--no-default-features` is the smallest build: nested and headless backends with the software renderer, and Vulkan.
- Each switch is forwarded: `gnoblin-core-impl/drm` turns on `gnoblin-compat-host/drm` and `gnoblin-compositor/drm`, and `gles` goes the same way down to `gnoblin-backend/gles`.
- A crate that depends on one of these crates sets `default-features = false` to keep the switch working. Its default would turn the feature back on.
- With `drm` off, `compositor.backend = drm` is refused with `this build has no DRM backend; rebuild with feature drm`, and `auto` does not pick it.
- With `gles` off, `compositor.renderer = gles` is refused naming the setting, and the log names the feature (`this build has no GLES renderer`). The software renderer is unchanged.

## Full suite

```sh
just test        # cargo xtask stage, then cargo test --workspace --all-targets
```

Run it on Agent37 through `lanes/a37-gate.sh run ID TREE test --workspace --no-fail-fast --locked`, with the output
sent to a log file. Measured on a 4-CPU instance (2026-11-14): a warm run takes 6 minutes (336 s and
352 s; 426 s after a rebuild, 709 s on a fresh instance's first run); a real-compositor test binary such as
`cargo test -p gnoblin-bin --test native_plugin` takes longer with busy loops of twice `nproc` running beside it. One call of the helper ends at about
15 minutes whatever `--timeout` it is given (the exec endpoint's own limit), so a loop of test runs is split into
calls of ten plain runs or five loaded ones. `--no-fail-fast` makes one failure list every other failure instead of
hiding them.

Plugin tests wait on observed state with a deadline that names what it waited for and the last state it saw, never on
sleeps or on the time a fade or a transition takes. Two things a wait must not read are a plugin's word for what the
compositor holds (a View's `input_mode` that a plugin wrote is not the one the pointer is routed by until the
compositor has it) and a rectangle taken before the window has a size. A claim that something does not happen is made
after an event that the compositor sends later than the thing it denies (a marker View the pointer moves onto), not
after a pause. Also run `cargo test -p gnoblin-bin --test native_plugin` ten times plain and five times with busy loops of twice
`nproc` beside it; the real-compositor tests share the machine with fifty-four siblings, and most of their races only
show then.

A failing test is never labelled "unrelated" or "a load flake" without a baseline run of the same test on a pristine
`origin/rust-compositor` tree. Until the baseline is red too, the failure belongs to the change under test. A test that
fails once is not flaky until the failure is understood: run it alone thirty times plain and thirty times loaded, find
whether the product, the test's wait or the machine's speed is at fault, and fix that, with a regression test when the
product was. A longer deadline or a retry is not a fix. A flake the suite shows only in a full parallel run is
reproduced by running several copies of the test binary at once (a plugin test binary under eight workers and eight busy loops
once showed a plugin reading a stale `decoration` about once in sixty runs).

## CI

Each workflow is a thin layer over a recipe or a script you can run yourself, so a red job is reproduced by its command:

| Workflow and job                   | What it proves                                                                                      | Run it yourself                                      |
| ---------------------------------- | --------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| `rust.yml`                         | The root gate, the extension workspace, MSRV, core-only, ABI, modular sessions, on Ubuntu           | `just workspace-ci`, `just ext-ci`, `just core-only` |
| `matrix.yml` `distro`              | Every test and the modular sessions, built in a Fedora 43, Arch, Debian 13 and Tumbleweed container | `scripts/ci/distro-test.sh IMAGE`                    |
| `matrix.yml` `renderer`            | Each renderer's tests and a session drawing with it: software, GLES (llvmpipe), Vulkan (lavapipe)   | `just renderer-test gles`                            |
| `matrix.yml` `drm-vm`              | The installed gnoblin on the DRM backend of each distribution's kernel, with real clients and input | `just vm-dist DIR`, then `scripts/ci/vm/run.sh`      |
| `matrix.yml` `gpu-vm`              | The same on a real GPU through virgl, on a self-hosted runner                                       | `CI_VM_MODE=gpu scripts/ci/vm/run.sh`                |
| `wlcs.yml`, `parity-reference.yml` | Wayland conformance, and parity with the Mutter-based reference sessions                            | `scripts/wlcs.sh`, `scripts/parity-reference.sh`     |

`scripts/ci/distro-test.sh IMAGE [RECIPE ...]` runs the recipes (`test` and `modular` by default) in a container of
IMAGE with docker or podman, as an ordinary user with your uid, and keeps the build in `target/distro/`.

`scripts/ci/vm/run.sh DISTRO PREFIX PLUGIN OUTDIR` boots `fedora-43`, `arch`, `debian-13` or `opensuse-tumbleweed`
under KVM, installs the clients, copies the tree `just vm-dist` installed to `/opt/gnoblin` and checks a session per
client (foot, GTK 4, GTK 3, Firefox, xeyes and xterm through Xwayland) and the input `wev` receives from the virtio mouse
(relative) and the virtio tablet (absolute), sent as device events through QMP by `scripts/ci/vm/input-check.sh`; the same
script checks against any running guest. With no GPU it uses
a 2D virtual GPU, so the guest draws with Mesa's llvmpipe and every check leaves a capture in OUTDIR. A known bug is an
expected failure in the script, named by its bead; when the bug is fixed the check passes and the run fails until the
entry is removed.

### The GPU runner

`gpu-vm` needs a machine with KVM, a GPU render node and QEMU built with virglrenderer. Register it as a self-hosted
runner of the repository with the label `gnoblin-gpu`, then set the repository variable `GNOBLIN_GPU_RUNNER` to `true`.
Until then the job is skipped. It never runs for a pull request, because a self-hosted runner must not run a fork's
code; it runs on pushes to the repository, on the nightly schedule and by hand.

## Core and std: providers

The compositor is split into core and std. Core is mechanism and a
minimal safe default; what the desktop does by convention is a provider, and providers are std's. `libgnoblin-std.so.1`
registers them with the core through the C ABI (`provider_register`, with the vtables of `gnoblin-core-abi`), so the core
carries no std code and no cargo feature chooses between the two:

| Provider                                                                                                                          | Lives in                                                                                        | With no std loaded                                                                           |
| --------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `window-management`, `accessibility` and `compositor` sections (policy, titlebar gestures, magnifier, colour filter, visual bell) | the configuration observer in `crates/gnoblin-std-impl/src/providers.rs`, calling `setting_set` | not read; the settings keep their defaults                                                   |

std registers no window manager. Placement and focus are plugins': the bundled `window-state` plugin starts std's focus
policy. With no plugin placing and focusing windows, `NullWm` from `gnoblin-wm-api` runs, with std loaded or not: windows
open at the origin at their natural size and none is focused. `crates/gnoblin-std-wm` (`Fallback`) is a window manager
for tests only; no session registers it.

`crates/gnoblin-provider-wire` is the one place that knows both ends of each vtable: std (and the bundled `system-dialogs`
plugin) export a Rust provider as a vtable, and the core wraps a registered vtable as the trait the compositor drives. The
slot mechanism and the portal's request queue and reply validation stay in core.

The portal, keyring and polkit dialogs are not std's: the bundled plugin `plugins/system-dialogs` registers the dialog
provider (`provider_register(PROVIDER_UI)`), and the compositor reaches it by message on the plugin's host thread. With no
dialog provider, a portal request is refused `no-ui`, a keyring prompt is declined and polkit stays unauthenticated.

`libgnoblin-services.so.1` registers no provider. It serves the classes of `gnoblin.services` and depends on the core alone,
and no crate of the core or of std names one of its crates: `cargo xtask deps` fails the edge (`services-beside-std`). The call
layer of the script runtimes, `gnoblin-std-dyn`, is the one exception, because it opens the library.

```sh
just core-only        # builds the core, fails if it links a std crate, and runs the no-provider suites
```

`just core-only` is the CI job `core-only`: the compositor and the core library link no std crate (their build reads
`gnoblin-std-abi` only through `gnoblin-sdkgen`, which renders the core's catalog), a session with no provider places
windows at the origin (`crates/gnoblin-wayland/tests/null_wm.rs`) and refuses portal requests `no-ui`
(`crates/gnoblin-compositor/tests/portal_no_ui.rs`).

When you add code or a test:

- Desktop policy goes in a std crate, never in core. That means a placement rule, a default look, a mapping from a
  configuration section to a setting, or anything a tiling plugin would replace. Core offers the mechanism (a setting key,
  a vtable) and std decides what it is set to.
- No crate outside the std tier names a std crate as a normal or build dependency: `cargo xtask deps` fails the edge
  (`std-below-core`). A test whose subject is the stock desktop may name one as a development dependency.
- A core test that needs a window manager holds for `NullWm`, or registers a provider in its own session (see below). Do not
  weaken a core test to pass without std.

A session of the compositor's own tests registers providers in place of plugins, as the traits the provider slots take:
`tests/support`'s `stock_providers()` in `gnoblin-compositor` puts `gnoblin-std-wm`'s `Fallback` and the plain test dialogs
(`gnoblin-dialog-api`'s `testing` feature, in place of the plugin) in
`SessionConfig::providers`, and `core_only` clears them. The Wayland engine's test sessions take their window manager from
`crates/gnoblin-wayland/tests/stock/mod.rs`: a test that starts a session builds its `Config` from `stock::config()`, never
`Config::default()`, and `gnoblin-std-wm` is a development dependency, so the library holds no provider.

The whole path through the C ABI, a real `libgnoblin-std.so.1` opened by a real compositor process, is
`crates/gnoblin-bin/tests/std_providers.rs`. It needs the std library staged beside the core (`cargo xtask stage`).

## Boundaries

Do not commit build prefixes, generated tarballs or local session configuration.

Name a crate that builds a binary after the binary, so `xdg-desktop-portal-gnoblin`
is the crate and the binary alike. Library crates take their area prefix, such as
`gnoblin-portal-core`.

## Packaging

`cargo xtask dist` installs the session into a prefix and writes `share/gnoblin/install-manifest` (see
[install layout](contributing/install-layout.md)); `just dist-check` checks how it links and what it installs. The release
workflow that builds distribution packages from that install, and runs them through a clean-install and login check on
each target, is tracked in [issue 379](https://github.com/kierandrewett/gnoblin/issues/379).
[Package repositories](scripts/pkgrepo/DESIGN.md) describes the signed repository that `scripts/pkgrepo` builds and
`.github/workflows/package-repository.yml` publishes.

Use small conventional commits. Keep unrelated working-tree changes out of a
commit, and explain the user-visible result in the commit body.

## Lint and format

Contributor guides are in [`contributing/`](contributing/): [source development](contributing/source-development.md),
[testing](contributing/testing.md), [hardware verification](contributing/real-hardware-verification.md),
[the SDK generator](contributing/sdk-generator.md), [ABI compatibility](contributing/abi-compatibility.md),
[install layout](contributing/install-layout.md) and [the documentation site](contributing/documentation-site.md).

See [Code quality](contributing/code-quality.md) for tool setup, language coverage,
whole-repository checks and formatting selected files.

For documentation prose, use `scripts/markdown-style.md` as the writing guide. Jev
review is required for staged Markdown and agent documentation changes. Create
`.env` in the repository root:

```dotenv
GNOBLIN_DOCS_JEV_PROVIDER=typesafe
GNOBLIN_TYPESAFE_API_KEY=replace-with-your-TypeSafe-key
# Or use OpenRouter instead:
# GNOBLIN_DOCS_JEV_PROVIDER=openrouter
# GNOBLIN_OPENROUTER_API_KEY=replace-with-your-OpenRouter-key
# Optional model override:
# GNOBLIN_DOCS_JEV_MODEL=jev-latest
```

`.env` is ignored by Git. Keep the key in that file and do not commit it.
With the provider configured, run:

```sh
python3 scripts/markdown-style.py review --fail-on-flags docs/page.md
```

The defaults are `jev-latest` on TypeSafe and `~typesafe/jev-latest` on
OpenRouter. Reviews use five concurrent requests by default; set
`--concurrency` to change that. Override the model with `--model` or
`GNOBLIN_DOCS_JEV_MODEL`.

The script includes the full Markdown guide in Jev's state and asks it to
classify each guide section. Jev returns a probability for each rule;
`--threshold` (default `0.9`) controls which results are marked for review. The score moves a few points between runs, so a lower
threshold flags pages for reasons that change from one run to the next.
`--fail-on-flags` exits nonzero if any rule is flagged. The report includes the
exact rule text and requires each flag to be fixed before completing the change.

The pre-commit hook sends staged Markdown source and the style guide to the
chosen provider; referenced image files are not sent. Review output uses color
in interactive terminals and plain text when captured. Use `--color never` or
`--color always` to override automatic color. Process environment variables
override values in `.env`.

See the [TypeSafe API reference](https://api.typesafe.ai/docs) and
[OpenRouter Jev guide](https://openrouter.ai/blog/tutorials/how-to-use-jev/)
for provider details. Agents only run Jev automatically when `.env` opts
in with `GNOBLIN_DOCS_JEV_PROVIDER`.

## Issues and commit hooks

Gnoblin uses Beads for its work queue and GitHub Issues as the shared record.
Install `bd`, authenticate `gh` for the repository, then install the hook once
per clone:

```sh
uv tool run --from pre-commit==4.6.2 pre-commit install
```

The hook syncs Beads and GitHub before each otherwise-valid commit. Commits
require a working GitHub connection and issue-write access. To commit offline,
explicitly skip this hook once with
`SKIP=beads-github-sync git commit ...`, then sync before the next commit. See
`.beads/README.md` for filing and importing issues.
