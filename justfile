# Canonical task runner for the Rust workspace.
#
# Everything CI runs is a recipe here, so a local `just ci` and the GitHub job
# cannot drift. Tools these recipes expect on PATH: the toolchain pinned in
# rust-toolchain.toml, `just`, and `cargo-deny`
# (`cargo install cargo-deny --locked`).

set shell := ["bash", "-euo", "pipefail", "-c"]

default: ci

# Compile every crate and every target, including tests and examples.
build:
    cargo build --workspace --all-targets

# Rewrite the tree with rustfmt.
fmt:
    cargo fmt --all

# Fail if any file is not rustfmt-clean. CI runs this instead of `fmt`.
fmt-check:
    cargo fmt --all --check

# Lint every target. Workspace lints already deny clippy::all, so warnings that
# only clippy can promote (from dependencies of a future feature set) also fail.
clippy:
    cargo clippy --workspace --all-targets -- --deny warnings

# Run unit tests, including the dependency-rule checker's own tests. The core library is staged first: `cargo test`
# builds `gnoblin-core-impl` in test mode and does not write `libgnoblin_core_impl.so`, so in a fresh tree the
# `libgnoblin-core.so.1` link its build script makes points at nothing and every test binary that links the core stops
# with exit 127 (the unit tests of `gnoblin` are the first). `cargo xtask stage` builds the library and its links.
# `--all-targets` builds every example as a test harness, so the polkit service's D-Bus tests, which run the
# `fake_polkit_helper` example as a program, have it built as one first.
test:
    cargo xtask stage
    cargo build -p gnoblin-service-polkit --example fake_polkit_helper
    cargo test --workspace --all-targets

# The tests that start a private `pipewire` daemon and read the frames a stream carries: the export crate's own
# failure-mode tests and the compositor-side capture end-to-end tests. `just test` runs them too; this recipe is the
# subset the CI `pipewire` job runs on a runner that installs the daemon. It needs the `pipewire` binary on PATH
# (`GNOBLIN_PIPEWIRE_BIN` names another), and a test fails, never skips, when there is none.
pipewire-test:
    cargo test --locked -p gnoblin-pipewire-export
    cargo test --locked -p gnoblin-wayland --test view_capture_e2e

# The core with no std code. The
# stock providers are std's and reach the core through `provider_register`, so the core's own build holds none of them.
# This builds the compositor and the core library, fails if a std crate is linked into them, and runs the suites whose
# subject is a session with no provider: `NullWm` places windows at the origin, and a portal request is refused `no-ui`.
# The one std crate their build may read is `gnoblin-std-abi`, and only through `gnoblin-sdkgen`: the core's build script
# renders its `gnoblin.model` catalog with the one SDK generator, which reads both ABIs' declarations. That is data read at
# build time, never linked; any other std crate, or another way to reach one at build time, fails here.
core-only:
    cargo build --locked -p gnoblin-compositor -p gnoblin-core-impl
    ! cargo tree --locked -p gnoblin-compositor -p gnoblin-core-impl --edges normal --prefix none | grep -E '^gnoblin-(std|a11y)'
    test "$(cargo tree --locked -p gnoblin-compositor -p gnoblin-core-impl --edges normal,build --prefix none | grep -E '^gnoblin-(std|a11y)' | cut -d' ' -f1 | sort -u | tr '\n' ' ')" = "gnoblin-std-abi "
    test "$(cargo tree --locked -p gnoblin-compositor -p gnoblin-core-impl --edges normal,build --invert gnoblin-std-abi --depth 1 --prefix none | grep -v '^gnoblin-std-abi ' | cut -d' ' -f1 | sort -u | tr '\n' ' ')" = "gnoblin-sdkgen "
    cargo test --locked -p gnoblin-wayland --test null_wm
    cargo test --locked -p gnoblin-compositor --test portal_no_ui

# Enforce the workspace dependency rules (xtask/src/deps.rs) over `cargo metadata`.
deps:
    cargo xtask deps

# Forbid stock logging: no logging crate named outside gnoblin-log and its sinks, and no
# `println!`-style or `tracing::` macro in library sources. `xtask/logging-allow.toml` lists the exceptions.
logging:
    cargo xtask logging

# Write the generated .proto text and sensitive table to target/gen-proto, for
# reading. The build generates them itself, in OUT_DIR, so this is a convenience:
# nothing it writes is checked in.
gen-proto:
    cargo xtask gen-proto

# Print every compat adapter's declared support matrix. Adapters declare theirs in
# `crates/compat/<crate>/support-matrix.json`; with none declared this prints the
# empty set and succeeds.
compat-report:
    cargo xtask compat-report

# Fail on a struct or enum two crates declare twice and `xtask/dupes-allow.toml`
# does not waive. Part of `just ci`. `just dupes-warn` prints the same report without
# failing, for a lane that is mid-migration.
dupes:
    cargo xtask dupes --deny

# The same report, exiting zero so a lane mid-migration can read it.
dupes-warn:
    cargo xtask dupes --warn

# Gnoblin draws no UI: fail on a UI library outside plugins/<name>, a schema class named after drawn UI, or a package
# named after a shell. Part of `just ci`. See xtask/src/no_ui.rs.
no-ui:
    cargo xtask no-ui

# Fail when the C ABI and its lock files disagree (crates/gnoblin-*-abi/abi.lock), or when a golden plugin of example 12
# (tests/modular/golden) is not the binary golden.lock records or has stopped looking like a plugin.
abi-check:
    cargo xtask abi-check

# Ask whether the stored golden plugins are what this machine's toolchain builds from the current SDK sources. Informational: a
# different toolchain or linker may differ, and only an owner replaces them (tests/modular/golden/regenerate.sh).
golden-check:
    tests/modular/golden/regenerate.sh --check

# The modular framework's suites (examples/README.md). Stage the core and std libraries, then run the shipped binary with native
# plugins on a headless backend: the `modular` target, `native_plugin*` (examples 1 and 8, the failures, the verbs, the spelling),
# `reload_session` (examples 10 and 18 and the bound on retired libraries), `startup` (examples 13 to 16: plugins found by their
# `config.kdl` blocks), `std_providers` (example 17), `plugin_prefix` (a std plugin and a core-only plugin started from a prefix the loader does
# not search), `roles`, and `abi_upgrade` (example 12: the golden plugins on the next minor, refused on another major, and the
# dependency validation with `readelf -d`, `nm -D`, `ldd` and `/proc/PID/maps`). Then the crates whose tests drive the real core and
# std libraries with a fake compositor: lifetimes, stale callbacks, generations, the C ABI. Add a suite here when it joins them.
modular:
    cargo xtask stage
    cargo test --locked -p gnoblin-bin --test modular --test abi_upgrade --test native_plugin --test native_plugin_failures --test native_plugin_verbs --test native_plugin_spelling --test std_providers --test plugin_prefix --test reload_session --test startup --test roles
    cargo test --locked -p gnoblin-core-impl -p gnoblin-plugin-host -p gnoblin-std-impl
    cargo test --locked -p gnoblinctl

# One renderer, end to end: its crate's tests, then a one-minute soak of a compositor session drawing with it (windows
# map, frames draw, the session locks and unlocks; see crates/gnoblin-bin/tests/gpu_memory_soak.rs). RENDERER is software,
# gles or vulkan; with no GPU, gles runs on Mesa's llvmpipe and vulkan on lavapipe, which
# scripts/ci-install-system-libraries.sh installs. The renderer tests skip themselves on a machine with no device for
# them, and the Vulkan renderer's validation test skips without the Khronos validation layer; here a skip fails the recipe, so the
# renderer job of matrix.yml cannot pass without testing its renderer.
renderer-test renderer:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{renderer}}" in software | gles | vulkan) ;; *) echo "renderer-test: RENDERER is software, gles or vulkan" >&2; exit 2 ;; esac
    log="$(mktemp)"
    trap 'rm -f "$log"' EXIT
    cargo test --locked -p "gnoblin-render-{{renderer}}" -- --nocapture 2>&1 | tee "$log"
    if grep -E "no surfaceless EGL context|no Vulkan device|no Vulkan loader|the validation layer is not installed" "$log"; then
        echo "renderer-test: there is no {{renderer}} device or validation layer here, so its tests skipped" >&2
        exit 1
    fi
    GNOBLIN_SOAK_RENDERER="{{renderer}}" GNOBLIN_SOAK_SECONDS=60 \
        cargo test --locked -p gnoblin-bin --test gpu_memory_soak -- --ignored --nocapture

# The installed tree the DRM VM checks copy into each guest (scripts/ci/vm/run.sh): a debug build installed under
# DESTDIR with the run path that finds the core, and the example std plugin beside it as DESTDIR/plugin/libstd_prelude.so.
vm-dist destdir:
    cargo build --locked --workspace
    cargo xtask dist install --prefix "{{destdir}}/prefix" --profile debug
    mkdir -p "{{destdir}}/plugin"
    cp "${CARGO_TARGET_DIR:-target}/debug/libstd_prelude.so" "{{destdir}}/plugin/"

# Fail on a -sys crate whose system package the CI install list lacks (scripts/ci-install-system-libraries.sh).
native-libs:
    cargo xtask native-libs

# Write a readable copy of every generated SDK file to target/sdk (the build renders them itself; nothing generated is committed); see contributing/sdk-generator.md.
gen-sdks:
    cargo xtask gen-sdks

# Prove the SDK generator is sound: deterministic render, the surface locks and the C ABI locks hold. Part of `just workspace-ci`.
gen-sdks-check:
    cargo xtask gen-sdks --check

# Check every fenced Rust example in docs/ with `cargo check` against the SDK crates. Not part of `just workspace-ci`:
# the Infrastructure workflow runs it with the documentation build (`yarn build` in infra/site).
docs-examples:
    cargo xtask docs-examples

# Count the schema tables that have no description comment (classes, properties, methods, parameters, signals, signal fields, variants,
# enums, enum values, callbacks) and the schema files that have no `title`. Report-only: it exits 0. `just docs-coverage-fail` fails on a gap, and `workspace-ci` runs that one.
docs-coverage:
    cargo xtask docs-coverage --counts

# The same, failing when any table has no description or any file has no title.
docs-coverage-fail:
    cargo xtask docs-coverage --fail

# Minimum supported Rust version: `rust-version` in Cargo.toml, measured against the
# exact pinned dependencies. Needs `rustup toolchain install 1.97.0 --profile minimal`
# locally; the CI `msrv` job installs it. Keep this version equal to `rust-version`.
msrv_toolchain := "1.97.0"

# Check every crate and target of the three workspaces with the minimum supported toolchain. The extension and devkit
# workspaces declare the same `rust-version`.
msrv:
    cargo +{{msrv_toolchain}} check --workspace --all-targets --locked
    cargo +{{msrv_toolchain}} check --manifest-path {{ext_manifest}} --workspace --all-targets --locked
    cargo +{{msrv_toolchain}} check --manifest-path {{devkit_manifest}} --workspace --all-targets --locked

# Build the workspace, the developer viewer and the XR extension in release mode, then install the session under PREFIX,
# with DESTDIR prepended for staging. Every installed file is listed in share/gnoblin/install-manifest.
# See xtask/src/dist.rs. Remove with `cargo xtask dist uninstall --prefix PREFIX`.
dist prefix="/usr/local" destdir="":
    cargo build --release --workspace
    cargo build --release --manifest-path {{devkit_manifest}} --target-dir "${CARGO_TARGET_DIR:-target}"
    cargo build --release --manifest-path extensions/gnoblin-xr/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-target}"
    cargo xtask dist install --prefix "{{prefix}}" --destdir "{{destdir}}"

# Make the build tree runnable: build gnoblin-core-impl and name it libgnoblin-core.so.1 beside target/debug/gnoblin, which
# records that name and finds it through its $ORIGIN run path. `cargo build --workspace` does the same; this is the way to
# run what `cargo build -p gnoblin-bin` built. `just stage --release` for the release tree. See xtask/src/stage.rs.
stage *args:
    cargo xtask stage {{args}}

# Check how the session links and what it installs. The debug build tree first (the core staged, the binary recording
# NEEDED libgnoblin-core.so.1 once and running with no LD_LIBRARY_PATH), then installs into three temporary trees (a private
# prefix with lib, a /usr stage with lib64, a /usr stage with a multiarch library directory) and checks each with the rules
# of `cargo xtask dist-check`: the core's SONAME and exports, no Rust runtime symbols, a plugin fixture that needs the
# core only and defines no gnoblin_*, every gnoblin NEEDED resolving inside the tree, links, header, pkg-config, the manifest
# and the glibc floor. The trees the launcher can run from (`--run`) also load a core-only plugin and a std plugin and start a
# headless session with each, reading /proc/PID/maps: a std plugin runs on the std beside the core and a core-only plugin maps
# no std, from a prefix the loader does not search. Needs a C compiler and pkg-config (a machine that links Rust has the
# first). See xtask/src/dist_check.rs.
dist-check:
    #!/usr/bin/env bash
    set -euo pipefail
    target="${CARGO_TARGET_DIR:-target}"
    scratch="$(mktemp -d)"
    trap 'rm -rf "$scratch"' EXIT
    cargo build --workspace
    cargo xtask stage --no-build
    cargo xtask dist-check --staged --plugin "$target/debug/libplugin_min.so" --std-plugin "$target/debug/libstd_prelude.so" --run
    # A private prefix: the binary finds the core through its $ORIGIN/../lib run path alone.
    cargo xtask dist install --prefix "$scratch/prefix" --profile debug
    cargo xtask dist-check --prefix "$scratch/prefix" --plugin "$target/debug/libplugin_min.so" --std-plugin "$target/debug/libstd_prelude.so" --run
    env -u LD_LIBRARY_PATH "$scratch/prefix/bin/gnoblin" --version
    cargo xtask dist uninstall --prefix "$scratch/prefix"
    # A distribution stage: /usr with lib64 (still inside the run path), then with a multiarch directory, which only the
    # loader's default search path reaches, so it is checked without running the binary.
    cargo xtask dist install --prefix /usr --destdir "$scratch/lib64" --libdir lib64 --profile debug
    cargo xtask dist-check --prefix /usr --destdir "$scratch/lib64" --libdir lib64 --plugin "$target/debug/libplugin_min.so" --std-plugin "$target/debug/libstd_prelude.so" --run
    multiarch="lib/$(uname -m)-linux-gnu"
    cargo xtask dist install --prefix /usr --destdir "$scratch/multiarch" --libdir "$multiarch" --profile debug
    cargo xtask dist-check --prefix /usr --destdir "$scratch/multiarch" --libdir "$multiarch" --plugin "$target/debug/libplugin_min.so" --std-plugin "$target/debug/libstd_prelude.so"

# Check advisories, licences, duplicate versions and git sources.
deny:
    cargo deny check

# The extension workspace (`extensions/gnoblin-xr`) is its own workspace with its own lockfile and target
# directory, so the root recipes above do not reach it. It uses the toolchain and the rustfmt settings at the
# repository root, and its own `deny.toml` (the root one carries exceptions only the root workspace uses).
ext_manifest := "extensions/gnoblin-xr/Cargo.toml"

# Fail if any file of the extension workspace is not rustfmt-clean.
ext-fmt-check:
    cargo fmt --manifest-path {{ext_manifest}} --all --check

# Lint every target of the extension workspace.
ext-clippy:
    cargo clippy --manifest-path {{ext_manifest}} --workspace --all-targets --locked -- --deny warnings

# Run the extension workspace's tests.
ext-test:
    cargo test --manifest-path {{ext_manifest}} --workspace --all-targets --locked

# Check the extension workspace's advisories, licences, duplicate versions and git sources against its own policy.
ext-deny:
    cargo deny --manifest-path {{ext_manifest}} --config extensions/gnoblin-xr/deny.toml check

# The extension workspace's whole gate.
ext-ci: ext-fmt-check ext-clippy ext-test ext-deny

# The developer viewer (`crates/gnoblin-devkit`) is a workspace of its own with its own lockfile, so that the
# `client_system` feature its window stack turns on in `wayland-backend` does not reach the session's crates through
# Cargo's feature unification. The root recipes above do not reach it. These build it into the root target directory,
# where its tests find the `gnoblin` they start; it uses the root toolchain, rustfmt settings and `deny.toml`.
devkit_manifest := "crates/gnoblin-devkit/Cargo.toml"

# Fail if any file of the devkit workspace is not rustfmt-clean.
devkit-fmt-check:
    cargo fmt --manifest-path {{devkit_manifest}} --all --check

# Lint every target of the devkit workspace.
devkit-clippy:
    cargo clippy --manifest-path {{devkit_manifest}} --workspace --all-targets --locked --target-dir "${CARGO_TARGET_DIR:-target}" -- --deny warnings

# Run the devkit's tests. Its integration tests start the session binary from the same target directory, so `gnoblin`
# is built first and `cargo xtask stage` builds and stages its core, std and services libraries and the bundled plugins.
devkit-test:
    cargo build -p gnoblin-bin
    cargo xtask stage
    cargo test --manifest-path {{devkit_manifest}} --workspace --all-targets --locked --target-dir "${CARGO_TARGET_DIR:-target}"

# Check the devkit workspace's advisories, licences, duplicate versions and git sources against the root policy.
devkit-deny:
    cargo deny --manifest-path {{devkit_manifest}} --config deny.toml check

# The devkit workspace's whole gate.
devkit-ci: devkit-fmt-check devkit-clippy devkit-test devkit-deny

# Syntax checks of the scripts and the tests of the package repository tool, the RPM target probe, the reference session
# matrix, the incident resource reporter and the contract recording (tests/check-fast.sh). They need no build.
script-tests:
    tests/check-fast.sh

# The root workspace's whole gate, in the order that fails fastest.
workspace-ci: fmt-check build clippy test deps logging dupes no-ui docs-coverage-fail abi-check native-libs gen-sdks-check deny

# Everything CI runs: the root workspace, the extension and devkit workspaces and the core build with no std providers.
ci: workspace-ci ext-ci devkit-ci core-only
