# Contributing to Gnoblin

This guide takes a change from a fresh clone to a merged pull request. The first section is the path; the sections after
it are reference.

Two files come with it:

- [AGENTS.md](AGENTS.md#hard-product-rules) holds the product rules and owner decisions every change keeps. They bind
  people as much as agents.
- [ARCHITECTURE.md](ARCHITECTURE.md) is the map of the tree. Its table "Where a change goes" names the crate to start
  in.

## From clone to merged change

### 1. Set up

You need Linux, [rustup](https://rustup.rs/) and a user who can run `sudo`. rustup installs the toolchain that
`rust-toolchain.toml` pins the first time you build.

```sh
git clone https://github.com/kierandrewett/gnoblin.git
cd gnoblin
scripts/ci-install-system-libraries.sh toolchain   # the libraries, a C compiler, pkg-config, git, just and Python
uv tool run --from pre-commit==4.6.2 pre-commit install   # the commit hook; needs uv
```

The install script uses apt-get, dnf, pacman or zypper, whichever the system has. It is the only list of system
packages, and every CI job runs it. [Prerequisites](#prerequisites) has the optional tools. If you work with coding
agents, put rules that apply only to you and your machine in `AGENTS.local.md`: Git ignores it, and AGENTS.md tells
agents to read it.

### 2. Build and run a session in a window

```sh
just dev-install                                   # build every crate and plugin, install into target/prefix
GNOBLIN_BACKEND=nested target/prefix/bin/gnoblin   # a session in a window of your desktop
```

The session reads your `~/.config/gnoblin/config.kdl`, or none, and runs every bundled plugin. Pass
`--config ./dev.kdl` to use another file. Close the window to end the session.

Run `just dev-install` again after each build, and start a new session: a config reload does not load rebuilt
libraries. `target/debug/gnoblin` runs without the install, but with no bundled plugins (see
[The core library in the build tree](#the-core-library-in-the-build-tree)).

### 3. Find where the change goes

Use the table in [ARCHITECTURE.md](ARCHITECTURE.md#where-a-change-goes), then read the crate's `//!` documentation and
its `DESIGN.md` if it has one. Check the change against the [invariants](ARCHITECTURE.md#invariants). If you are
fixing a filed issue, say so in the pull request.

To work on a bundled plugin without reinstalling, point its block at the build; Gnoblin reloads a plugin when its file
changes:

```kdl
// dev.kdl: your configuration, with window-menu loaded from the build
include "~/.config/gnoblin/config.kdl" optional=true
window-menu {
    path "/home/you/src/gnoblin/target/debug/libwindow_menu.so"   // an absolute path
}
```

Start the session with `--config ./dev.kdl`, then `cargo build -p gnoblin-plugin-window-menu` reloads the plugin in the
running session. Git does not ignore `dev.kdl`, so keep it out of your commits.

### 4. Run the tests that cover it

Start narrow, then widen when the change crosses crates:

| You changed                                       | Run                                                      |
| ------------------------------------------------- | -------------------------------------------------------- |
| Any crate                                         | `cargo xtask stage`, then `cargo test -p CRATE`          |
| The plugin host, a library, the SDK or an example | `just modular`                                           |
| The C ABI or the schema                           | `just abi-check` and `just gen-sdks-check`               |
| What a published SDK crate ships or depends on    | `just sdk-consumer`                                      |
| Drawing, effects or a renderer                    | `just renderer-test software`, `gles` and `vulkan`       |
| A Wayland protocol                                | its crate's tests, `cargo xtask protocol-crates --check` |
| Wayland conformance                               | `scripts/wlcs.sh`                                        |
| What the core does with no plugin                 | `just core-only`                                         |
| The install or how the session links              | `just dist-check`                                        |
| The developer viewer                              | `just devkit-ci`                                         |
| The Python or the Node SDK                        | `just python-sdk-ci` or `just node-sdk-ci`               |
| A Rust example in `docs/`                         | `cargo xtask docs-examples PAGE.md`                      |
| A script                                          | `just script-tests`                                      |
| Anything, before you open a pull request          | `just workspace-ci`                                      |

`cargo xtask abi-check --update` and `cargo xtask gen-sdks --update` record an intended additive change in the lock
files; review the diff like source. A test you add follows [Write tests that hold](#write-tests-that-hold).

Then try the change the way a person uses it: real clients and real input in the nested session from step 2. A passing
test does not prove the desktop works.

### 5. Update the documentation in the same change

- A change to behaviour, a default, a setting, a command or an API updates the page in `docs/` that describes it. See
  [Documentation](#documentation).
- There is no changelog file. The commit history and the release notes GitHub makes from merged pull requests are the
  record, so the commit body and the pull request say what a user or plugin author notices.
- Internal reasoning goes in a source comment or the crate's `DESIGN.md`, never in `docs/`.

### 6. Commit

Commit on a branch, never on `main`: `main` changes only when a maintainer merges a pull request. Write small
[conventional commits](https://www.conventionalcommits.org/) that each leave the tree working: `type(area): subject`,
where the type is `feat`, `fix`, `docs`, `test`, `refactor`, `perf` or `chore` and the area is the crate or part you
changed (`fix(nested): ...`, `docs(site): ...`). The body says what the user sees and why.

The hook refuses a commit or merge commit on `main`, then checks the files you stage: rustfmt, Ruff, ShellCheck, shfmt,
ESLint, Prettier and the documentation review. It also syncs the Beads issue queue with GitHub (see [Issues](#issues)).
Without Beads, or without a key for the documentation review (see [Documentation](#documentation)), skip those two hooks
and say so in the pull request:

```sh
SKIP=beads-github-sync,markdown-jev-review git commit
```

### 7. Open a pull request

Push your branch, to your fork or to this repository if you can write to it, and open a pull request against `main`.
GitHub refuses a push to `main` itself. The template asks what changed for the user, what you ran and what you could
not check. CI runs the workflows whose paths your change touches; [CI](#ci) says how to run each job yourself.

A maintainer reviews and labels the pull request. The label (`enhancement`, `bug`, `packaging`, `documentation`)
picks its section of the release notes, as `.github/release.yml` sets. A change to the product rules in AGENTS.md needs
the owner's agreement first: open an issue to discuss it.

## Prerequisites

| Tool                                               | Needed for                                    |
| -------------------------------------------------- | --------------------------------------------- |
| rustup                                             | every build; it installs the pinned toolchain |
| `scripts/ci-install-system-libraries.sh`           | every build and test                          |
| [uv](https://docs.astral.sh/uv/)                   | the commit hook and `scripts/quality.sh`      |
| `cargo-deny` (`cargo install cargo-deny --locked`) | `just deny`, `just workspace-ci`              |
| `bd` and an authenticated `gh`                     | the Beads sync; maintainers                   |
| Node 22 and Yarn through Corepack                  | building the website (`infra/site`)           |
| maturin 1.16 and CPython 3.11 or later             | building the Python SDK (`just python-sdk`)   |
| Node 24 and npm                                    | building the Node SDK (`just node-sdk`)       |

The install script takes groups after the base list:

```sh
scripts/ci-install-system-libraries.sh            # the libraries the build links and the programs the tests start
scripts/ci-install-system-libraries.sh toolchain  # also a C compiler, pkg-config, git, just and Python
scripts/ci-install-system-libraries.sh wlcs       # also what scripts/wlcs.sh needs
scripts/ci-install-system-libraries.sh list       # print the package names only
```

The tests need no X server and no GPU. A test that needs a render node prints `skipping` and passes without one.

## Build

`justfile` holds every recipe CI runs, so a local run and a CI job cannot drift. `just --list` shows them.

```sh
just build           # cargo build --workspace --all-targets
just stage           # cargo xtask stage: the core, std and services libraries beside target/debug/gnoblin
just dist PREFIX     # release build (fat LTO), installed under PREFIX
just preview PREFIX  # gate build of the session and the devkit, installed under PREFIX: what a devkit preview ships
```

### The core library in the build tree

The compositor is in `libgnoblin-core.so.1`, not in the `gnoblin` launcher. The launcher and every plugin link the
library through a stub, and Cargo cannot make a binary wait for a `cdylib`. Build in this order:

1. The core library: `cargo xtask stage` (`--release` for the release tree). It builds `gnoblin-core-impl`, refuses a
   library that `dist-check` would refuse, and stages std and services beside it.
2. The launcher: `cargo build -p gnoblin-bin`.
3. Plugins: `cargo build -p <plugin>`. A plugin needs no library to build.

`cargo build --workspace` stages the core itself. `cargo test` does not, so a fresh tree fails with
`libgnoblin-core.so.1: cannot open shared object file`. `just test` stages first.

The plugin host loads bundled plugins only from an installed layout (`<libdir>/gnoblin/plugins`), and a build tree is
not one. `target/debug/gnoblin` therefore runs with no bundled plugins: no window frames, focus or workspaces. Use it
for core work, and the private install from step 2 for everything else.

`GNOBLIN_CORE_LIB_DIR=target/debug` links the real core library instead of the stub. `GNOBLIN_RPATH` replaces the run
path of `gnoblin`; empty leaves none, for a `/usr` build. `GNOBLIN_STD_DIR` and `GNOBLIN_SERVICES_DIR` name a
directory to search first for that library.

### Features and workspaces

`gnoblin-core-impl` has two features, both on by default. `drm` is the hardware backend and implies `gles`, the GLES
renderer. `--no-default-features` builds the nested and headless backends with the software and Vulkan renderers. A
crate that depends on a crate with these features sets `default-features = false`, so the switch keeps working.

`crates/gnoblin-devkit` is a separate Cargo workspace. The root recipes do not reach it; `just devkit-ci` does.

### The Python and Node SDKs

The Python SDK (`crates/gnoblin-python`, the module `gnoblin`) and the Node SDK (`crates/gnoblin-node`, the package
`gnoblin`) are the Rust SDK built as extension modules with its `program` feature: a plugin written with them runs as
a program, and the module reaches the session over the socket the session gives it. Each is a Cargo workspace of its
own with its own lockfile, so the root recipes do not reach them. Their classes are generated at build time, and their
typings are made by the binding tools; neither is committed.

```sh
just python-sdk        # maturin builds the module and its .pyi stubs; stage makes target/debug/sdk/python
just python-sdk-smoke  # no NEEDED libgnoblin-*, the import with PYTHONPATH=target/debug/sdk/python, the stubs match
just python-sdk-ci     # fmt, clippy, build and smoke
just node-sdk          # npm install, then napi build: addon, index.js, index.d.ts; stage makes target/debug/sdk/node
just node-sdk-smoke    # no NEEDED libgnoblin-*, require, index.d.ts matches the addon, tsc --noEmit on a .mts file
just node-sdk-ci       # fmt, clippy, build and smoke
```

A plugin needs no pip or npm step: `cargo xtask dist install` puts the staged homes in `<libdir>/gnoblin/python` and
`<libdir>/gnoblin/node`, where a plugin's process finds `gnoblin`. Outside a session, `import gnoblin` and
`require("gnoblin")` load, and every call into the session fails with `unavailable: not running as a plugin`. A plugin
runs only when the session starts it from its block in `config.kdl`. `crates/gnoblin-sdkgen/DESIGN.md` ("The Python
and Node classes") has the mapping, the homes, the event loops and the failure modes.

## Run a session

```sh
GNOBLIN_BACKEND=nested target/prefix/bin/gnoblin    # a session in a window of your desktop
GNOBLIN_BACKEND=headless target/prefix/bin/gnoblin  # the same session with no window
target/prefix/bin/gnoblin-devkit                    # a headless session shown in windows, with a renderer menu
```

The devkit is installed only when it was built:
`cargo build --manifest-path crates/gnoblin-devkit/Cargo.toml --target-dir target`, then the install from step 2.

`gnoblinctl plugin list` and `gnoblinctl log --plugin NAME` show what a running session loaded and why a plugin
failed. A nested session is not a login: see [Verify on real hardware](#verify-on-real-hardware).

## Test

| Command                            | What it checks                                                      |
| ---------------------------------- | ------------------------------------------------------------------- |
| `just ci`                          | Everything CI runs: every workspace, the core-only build, the SDK   |
| `just workspace-ci`                | The root gate: format, build, clippy, tests, xtask rules, ABI locks |
| `just test`                        | Every crate's unit and integration tests                            |
| `just modular`                     | The shipped binary with the example plugins, reload and ABI upgrade |
| `just core-only`                   | The core links no std crate; a session with no provider is correct  |
| `just renderer-test RENDERER`      | One renderer (`software`, `gles`, `vulkan`) and a session drawing   |
| `just pipewire-test`               | The PipeWire export and capture; needs `pipewire` on `PATH`         |
| `just abi-check`                   | The C ABI lock files and the golden plugins of `tests/modular`      |
| `just dist-check`                  | How the session links and what it installs, in three prefixes       |
| `just sdk-check`                   | The published SDK crates: one version, exact pins, metadata         |
| `just sdk-consumer`                | The SDK crates packaged, and plugins built from the packages        |
| `just script-tests`                | The scripts' syntax and their tests; no build needed                |
| `scripts/wlcs.sh`                  | The Wayland Conformance Suite against `tests/wlcs/expected.toml`    |
| `scripts/real-host-conformance.sh` | Nested backend under real Sway or Weston; devkit window under Sway  |
| `tests/x11-clients-e2e.sh OUT_DIR` | Real X11 clients under Xwayland in a real session                   |

Unit tests sit beside their code. Tests that start a real compositor are in `crates/gnoblin-bin/tests`.

### Write tests that hold

- Wait on observed state with a deadline that names what it waited for and the last state it saw. Never sleep, and
  never wait for the length of an animation.
- Read state from the compositor, not from what a plugin wrote. Prove that something does not happen after an event
  the compositor sends later than the thing you deny.
- A core test holds for `NullWm`, or registers providers in its own session: `stock_providers()` in
  `crates/gnoblin-compositor/tests/support`, `stock::config()` in `gnoblin-wayland-testkit`.
- A failure is not "unrelated" or "a flake" until the same test fails on a clean checkout of `main`. Run a suspect
  test alone thirty times, plain and with busy loops of twice `nproc` beside it, and fix the cause. A longer deadline
  or a retry is not a fix.

## CI

Each workflow runs a recipe or a script, so you reproduce a red job with its command.

| Job                   | What it proves                                  | Run it yourself                       |
| --------------------- | ----------------------------------------------- | ------------------------------------- |
| `rust.yml`            | Every workspace gate, MSRV, core-only, ABI, SDK | `just ci`, `just msrv`                |
| `matrix.yml` distro   | `just test` and `just modular` per distribution | `scripts/ci/distro-test.sh IMAGE`     |
| `matrix.yml` renderer | Each renderer on llvmpipe or lavapipe           | `just renderer-test gles`             |
| `matrix.yml` drm-vm   | Each distribution's kernel, with real input     | `scripts/ci/vm/run.sh`                |
| `matrix.yml` gpu-vm   | The same on a real GPU through virgl            | `CI_VM_MODE=gpu scripts/ci/vm/run.sh` |
| `wlcs.yml`            | Wayland conformance                             | `scripts/wlcs.sh --gate`              |
| `infra.yml`           | The website builds and its examples compile     | `yarn build` in `infra/site`          |
| `publish-sdk.yml`     | The SDK crates published to crates.io           | `just sdk-consumer` (no upload)       |

`scripts/ci/distro-test.sh IMAGE` runs the recipes in a container with Docker or Podman, so a failure on one
distribution reproduces on your machine.

`scripts/ci/vm/run.sh DISTRO PREFIX PLUGIN OUTDIR` boots a cloud image under KVM, installs the tree from
`just vm-dist`, starts a session per client and sends pointer and tablet input through QMP. Each check leaves a capture
in OUTDIR. A run that cannot take a seat stops before the first check, and `seatd.txt` in OUTDIR holds the seat daemon's
unit, status and journal, which say why. A known bug is an expected failure in the script, named by its bead. When the bug
is fixed the run fails until you remove the entry.

### The GPU runner

`gpu-vm` needs a machine with KVM, a GPU render node and QEMU built with virglrenderer. Register it as a self-hosted
runner with the label `gnoblin-gpu`, then set the repository variable `GNOBLIN_GPU_RUNNER` to `true`. The job never runs
for a pull request, because a self-hosted runner must not run a fork's code.

## Release the Rust SDK

The Rust plugin SDK is two crates on crates.io (`cargo xtask sdk-check --list`): `gnoblin`, which a plugin depends on, and
`gnoblin-macros`, its attribute macros. They go to crates.io together, at the Gnoblin version, and `gnoblin` pins the macros
exactly. The rest of the SDK's code is files of `gnoblin` that unpublished workspace crates compile too, and its generated
part is committed (`cargo xtask sdk-render`). `.github/workflows/publish-sdk.yml` uploads them. To release a version:

1. On a branch, set the version and check the set:

    ```sh
    cargo xtask set-version 0.2.0-alpha.1   # the workspace version, the 2 pins, the separate workspaces, the lockfiles
    just sdk-consumer                       # sdk-check, a dry-run publish, plugins built from the packages
    ```

    Then run `just workspace-ci` and open the pull request. Two kinds of version need more:

    - A stable version (no pre-release part) needs the release commit that freezes the ABIs: `released` set in the
      three `abi.lock` files. The workflow refuses it otherwise.
    - A version for a new `ABI_MAJOR` must be a breaking version, with a new line in `ABI_MAJORS`
      (`xtask/src/sdk_check.rs`).

2. After the merge, push the tag `gnoblin-v<version>` on the merged commit, or run the workflow from the Actions tab
   on `main` with the version.
3. Approve the run in the `crates-io` environment. The workflow publishes the crates in release order and waits until
   each crate is in the index. It then builds plugins from crates.io in a clean folder. A rerun after a failure
   publishes only what is missing: it skips a version that crates.io already has with the same package.

When crates.io already has one of the versions with a different package, the run fails before it uploads anything and
names the crate and both sha256 checksums. The published crate came from another commit, and the set must not mix two.

- Release the whole set again at the next version, from step 1.
- Never yank a version to reuse it: crates.io never takes a version number twice, yanked or not.

### The first publish and trusted publishing

The workflow has no token: crates.io gives it one for 30 minutes through trusted publishing, which you can turn on only
for a crate that exists. Publish the first version by hand, once:

1. Sign in to crates.io with the GitHub account that owns the repository. Create an API token with the scopes
   `publish-new` and `publish-update`, the crate pattern `gnoblin*` and a short expiry.
2. Set the version as in step 1 above and merge it. Then, in a clean clone of the merged commit:

    ```sh
    cargo login   # paste the token
    from=gnoblin-macros   # the first crate to publish
    for crate in $(cargo xtask sdk-check --list | sed -n "/^$from\$/,\$p"); do
        cargo publish --locked -p "$crate" || break
    done
    ```

    crates.io limits how many new crates an account creates in a short time. When it refuses a crate, wait for the
    time it names, set `from` to that crate and run the loop again.

3. On crates.io, in both crates' settings under Trusted Publishing, add a GitHub publisher: the owner and
   repository of `[workspace.package] repository`, the workflow `publish-sdk.yml` and the environment `crates-io`.
4. On GitHub, under Settings, Environments, create the environment `crates-io`. Make the maintainers its required
   reviewers, and allow only the branch `main` and the tags `gnoblin-v*` to deploy to it.
5. Revoke the token on crates.io.

Later releases need only the steps above.

## Verify on real hardware

Headless tests and VMs do not prove a login, a real seat or a GPU. Before a release, log in to **Gnoblin** from the
display manager and record the build, distribution, GPU, displays and scales. Then check:

1. `gnoblinctl session get ID backend` prints `"drm"`.
2. Every display lights, and pointer, keyboard and touch work. Switching to another VT and back leaves no key held.
3. Unplugging a monitor moves its windows to another display. Plugging it back restores the output.
4. A second `GNOBLIN_BACKEND=drm gnoblin --role compositor` on the same seat stops with a clear error and leaves the
   session alone.
5. `gnoblinctl plugin list` shows each expected plugin `running`. Bars, menus and the launcher respond near every edge.
6. Focus, typing, maximise, fullscreen, titlebar drag and edge resize work. A screenshot does not prove input.
7. `gnoblinctl config reload` applies a visible change and keeps windows. A touchpad's `tap-to-click` turns on and off.
8. The lock screen takes input, and the session recovers after unlock.
9. A screen share shows the chosen monitor and ends when stopped.
10. With `GNOBLIN_DRM_MODESET=1`, a mode change works and an unlisted mode is refused.
11. Steps 2 and 6 pass again with the Vulkan renderer.

Record failures apart from skipped checks, with the commands, logs and what you saw.

## Install layout

`cargo xtask dist install --prefix PREFIX` installs a release build. `--destdir DIR` stages it for a package,
`--profile NAME` picks `target/NAME`, and `--libdir NAME` sets the library directory (`lib`, `lib64` or a multiarch
path). `share/gnoblin/install-manifest` lists every file with its sha256. `cargo xtask dist uninstall --prefix PREFIX`
removes exactly those files, and `cargo xtask dist-check --prefix PREFIX` checks an installed tree.

| Path                                                     | What it is                                      |
| -------------------------------------------------------- | ----------------------------------------------- |
| `bin/gnoblin`, `bin/gnoblinctl`, `bin/gnoblin-devkit`    | The session, its client, the developer viewer   |
| `libexec/xdg-desktop-portal-gnoblin`                     | The portal backend                              |
| `<libdir>/libgnoblin-{core,std,services}.so.1*`          | The libraries, with their SONAME and links      |
| `include/gnoblin/*.h`, `<libdir>/pkgconfig/gnoblin-*.pc` | Headers and pkg-config files                    |
| `<libdir>/gnoblin/plugins/`                              | The bundled plugins and packaged plugins        |
| `share/wayland-sessions/gnoblin.desktop`                 | The login-manager entry                         |
| `lib/systemd/user/gnoblin-session.target`                | The systemd user target                         |
| `share/dbus-1/services/`, `share/xdg-desktop-portal/`    | Portal activation and routing                   |
| `lib/security/`, `lib/pam.d/gnoblin-lock`                | The keyring PAM module and the lock PAM service |

`gnoblin` finds its libraries under its own prefix, so a private prefix needs no `LD_LIBRARY_PATH`.
`xtask/src/dist.rs` is the source of truth, and `packaging/README.md` describes the system files.
`scripts/pkgrepo/` builds the package repositories, and `.github/workflows/package-repository.yml` publishes them.

## Lint and format

```sh
just fmt                                          # rustfmt over the workspace
./scripts/quality.sh format --files path/to/file  # rewrite the files you name
SKIP=beads-github-sync,markdown-jev-review ./scripts/quality.sh lint   # every tracked file, without the sync or the review
./scripts/quality.sh lint --from-ref origin/main --to-ref HEAD
```

`scripts/quality.sh lint` runs every hook of `.pre-commit-config.yaml`, the Beads sync and the documentation review
included; `SKIP` leaves those out. The config pins the tools, and a missing tool fails the check. Test a change to the
tooling with `python3 tests/quality-tools.py`.

Lines are at most 120 columns, indented with 4 spaces (2 in JSON and YAML); `.editorconfig` and `rustfmt.toml` hold
this. In JavaScript and TypeScript (`infra/site`, `infra/repo-index`, `infra/terraform/worker.js`), start each module
with a short header and document public exports. A necessary `any` or type assertion has a comment that gives the
reason.

Name a crate that builds a binary after the binary (`xdg-desktop-portal-gnoblin`). Name a library crate with its area
prefix (`gnoblin-portal-core`). Do not commit build prefixes, tarballs or local session configuration.

## Documentation

`docs/` is the published site at gnoblin.org. `infra/site/README.md` says how to preview it and how to add a page, and
`scripts/markdown-style.md` is the writing guide. Check a page before you commit it:

```sh
npx --yes prettier@3.9.6 --write docs/page.md
python3 scripts/markdown-style.py lint --fail-on-flags docs/page.md     # structure; no account needed
python3 scripts/markdown-style.py review --fail-on-flags docs/page.md   # the Jev review of every rule
```

The review and its commit hook call a model through TypeSafe or OpenRouter. Put the provider in `.env` at the
repository root, which Git ignores:

```dotenv
GNOBLIN_DOCS_JEV_PROVIDER=typesafe
GNOBLIN_TYPESAFE_API_KEY=replace-with-your-TypeSafe-key
# GNOBLIN_DOCS_JEV_PROVIDER=openrouter
# GNOBLIN_OPENROUTER_API_KEY=replace-with-your-OpenRouter-key
```

Each `##` section of the guide is one rule. `--threshold` (default `0.9`) sets the probability that flags a rule.
`--model` (or `GNOBLIN_DOCS_JEV_MODEL`) and `--concurrency` override the defaults. Without a key, commit with
`SKIP=markdown-jev-review` and say so in the pull request; a maintainer runs the review.

A removed or renamed page gets no redirect: fix every link to it. The site build fails on a broken link.

## Issues

Bugs and tasks live on [GitHub Issues](https://github.com/kierandrewett/gnoblin/issues). Search before you file. A bug
report names the build (`gnoblin --version`), the distribution, the backend and renderer, and the log
(`gnoblinctl log`).

Maintainers also keep the issues in [Beads](https://github.com/steveyegge/beads) (`bd`), which adds dependencies and a
ready queue, and a commit hook syncs it with GitHub in both directions. `.beads/README.md` has the setup and commands.
