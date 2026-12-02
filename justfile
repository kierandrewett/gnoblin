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

# Run unit tests, including the dependency-rule checker's own tests. `--all-targets` builds every example as a test harness,
# so the polkit service's D-Bus tests, which run the `fake_polkit_helper` example as a program, have it built as one first.
test:
    cargo build -p gnoblin-service-polkit --example fake_polkit_helper
    cargo test --workspace --all-targets

# The tests that start a private `pipewire` daemon and read the frames a stream carries: the export crate's own
# failure-mode tests and the compositor-side capture end-to-end tests. `just test` runs them too; this recipe is the
# subset the CI `pipewire` job runs on a runner that installs the daemon. It needs the `pipewire` binary on PATH
# (`GNOBLIN_PIPEWIRE_BIN` names another), and a test fails, never skips, when there is none.
pipewire-test:
    cargo test --locked -p gnoblin-pipewire-export
    cargo test --locked -p gnoblin-wayland --test view_capture_e2e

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

# One renderer, end to end: its crate's tests. RENDERER is software, gles or vulkan; with no GPU, gles runs on Mesa's
# llvmpipe and vulkan on lavapipe, which scripts/ci-install-system-libraries.sh installs. The renderer tests skip themselves
# on a machine with no device for them, and the Vulkan renderer's validation test skips without the Khronos validation layer;
# here a skip fails the recipe, so the renderer job of matrix.yml cannot pass without testing its renderer.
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

# The installed tree the DRM VM checks copy into each guest (scripts/ci/vm/run.sh): a debug build installed under
# DESTDIR.
vm-dist destdir:
    cargo build --locked --workspace
    cargo xtask dist install --prefix "{{destdir}}/prefix" --profile debug

# Fail on a -sys crate whose system package the CI install list lacks (scripts/ci-install-system-libraries.sh).
native-libs:
    cargo xtask native-libs

# Minimum supported Rust version: `rust-version` in Cargo.toml, measured against the
# exact pinned dependencies. Needs `rustup toolchain install 1.97.0 --profile minimal`
# locally; the CI `msrv` job installs it. Keep this version equal to `rust-version`.
msrv_toolchain := "1.97.0"

# Check every crate and target of both workspaces with the minimum supported toolchain. The extension workspace
# declares the same `rust-version`.
msrv:
    cargo +{{msrv_toolchain}} check --workspace --all-targets --locked
    cargo +{{msrv_toolchain}} check --manifest-path {{ext_manifest}} --workspace --all-targets --locked

# Build the workspace and the XR extension in release mode, then install the session under PREFIX, with DESTDIR
# prepended for staging. Every installed file is listed in share/gnoblin/install-manifest.
# See xtask/src/dist.rs. Remove with `cargo xtask dist uninstall --prefix PREFIX`.
dist prefix="/usr/local" destdir="":
    cargo build --release --workspace
    cargo build --release --manifest-path extensions/gnoblin-xr/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-target}"
    cargo xtask dist install --prefix "{{prefix}}" --destdir "{{destdir}}"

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

# Syntax checks of the scripts and the tests of the package repository tool, the RPM target probe, the reference session
# matrix, the incident resource reporter and the contract recording (tests/check-fast.sh). They need no build.
script-tests:
    tests/check-fast.sh

# The root workspace's whole gate, in the order that fails fastest.
workspace-ci: fmt-check build clippy test deps logging dupes native-libs deny

# Everything CI runs: the root workspace and the extension workspace.
ci: workspace-ci ext-ci
