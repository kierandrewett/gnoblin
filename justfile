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
# `fake_polkit_helper` example as a program, have it built as one first. The program-language session tests
# (`modular/program_languages.rs`) are skipped here: they need the SDKs, which need maturin and Node 24, and the distribution
# containers of the CI matrix have neither. `just program-languages` runs them. `--no-fail-fast` runs every test binary
# when one fails, so a failure early in the workspace does not hide the result of the binaries after it.
test:
    cargo xtask stage
    cargo build -p gnoblin-service-polkit --example fake_polkit_helper
    cargo test --workspace --all-targets --no-fail-fast -- --skip program_languages::

# The tests that start a private `pipewire` daemon and read the frames a stream carries: the export crate's own
# failure-mode tests and the compositor-side capture end-to-end tests. `just test` runs them too; this recipe is the
# subset the CI `pipewire` job runs on a runner that installs the daemon. It needs the `pipewire` binary on PATH
# (`GNOBLIN_PIPEWIRE_BIN` names another), and a test fails, never skips, when there is none.
pipewire-test:
    cargo test --locked -p gnoblin-pipewire-export
    cargo test --locked -p gnoblin-wayland --test view_capture_e2e

# The core with no std code. The stock providers are std's and reach the core through `provider_register`, so the core's
# own build holds none of them.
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

# The published Rust SDK crates are one set crates.io takes (xtask/src/sdk_check.rs): the workspace version, exact pins
# between them, no path or git dependencies, the release order, crates.io metadata, licences and the ABI major.
sdk-check:
    cargo xtask sdk-check

# Package every SDK crate and build it from its package, as `cargo publish` does, without uploading: one dry-run publish of
# the whole set, in release order, with the unpublished crates served to each other from their packages. The dry run
# deletes its packages, so `cargo package` writes the same packages again, unverified, to target/package (or
# $CARGO_TARGET_DIR/package), where the check wants one per crate within the crates.io upload limit.
sdk-package: sdk-check
    packages=$(cargo xtask sdk-check --list | sed 's/^/-p /') && \
        cargo publish --dry-run --locked $packages && \
        cargo package --no-verify --locked $packages
    cargo xtask sdk-check --crates "${CARGO_TARGET_DIR:-target}/package"

# Build new plugins outside the repository from the packages of `sdk-package`, with a CARGO_HOME of their own, and check
# what each links (scripts/ci/sdk-consumer.sh).
sdk-consumer: sdk-package
    scripts/ci/sdk-consumer.sh "${CARGO_TARGET_DIR:-target}/package"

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
# The program-language sessions are skipped here, as in `test`; `just program-languages` runs them.
modular:
    cargo xtask stage
    cargo test --locked --no-fail-fast -p gnoblin-bin --test modular --test abi_upgrade --test native_plugin --test native_plugin_failures --test native_plugin_verbs --test native_plugin_spelling --test std_providers --test plugin_prefix --test reload_session --test startup --test roles -- --skip program_languages::
    cargo test --locked --no-fail-fast -p gnoblin-core-impl -p gnoblin-plugin-host -p gnoblin-std-impl
    cargo test --locked -p gnoblinctl

# The program-language sessions (`modular/program_languages.rs`): Python, JavaScript and TypeScript plugins on the staged
# SDKs. Builds the SDKs first (maturin and Node 24 on PATH) and type-checks example 52 against them.
program-languages: sdks example-typecheck
    cargo xtask stage
    cargo test --locked -p gnoblin-bin --test modular program_languages::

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

# Write a readable copy of every generated SDK file to target/sdk (the build renders them itself; nothing generated is
# committed); see crates/gnoblin-sdkgen/DESIGN.md.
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

# Check every crate and target of both workspaces with the minimum supported toolchain. The devkit workspace declares the
# same `rust-version`.
msrv:
    cargo +{{msrv_toolchain}} check --workspace --all-targets --locked
    cargo +{{msrv_toolchain}} check --manifest-path {{devkit_manifest}} --workspace --all-targets --locked

# Build the workspace and the developer viewer in release mode, then install the session under PREFIX,
# with DESTDIR prepended for staging. Every installed file is listed in share/gnoblin/install-manifest.
# See xtask/src/dist.rs. Remove with `cargo xtask dist uninstall --prefix PREFIX`.
dist prefix="/usr/local" destdir="":
    cargo build --release --workspace
    cargo build --release --manifest-path {{devkit_manifest}} --target-dir "${CARGO_TARGET_DIR:-target}"
    cargo xtask dist install --prefix "{{prefix}}" --destdir "{{destdir}}"

# Build the session a devkit preview ships and install it under PREFIX, in the gate profile (`cargo xtask dist install` copies what
# a build wrote and builds nothing). One cargo run builds the three libraries, the bundled plugins, the launcher, `gnoblinctl`, the
# portal, the PAM module and xtask itself: Cargo unifies features within a run, so a second run for the launcher would build the
# shared crates again, and the debug build of xtask that `cargo xtask` starts would build its dependencies a third time. The devkit,
# a workspace of its own, follows in the same target directory. Set CARGO_TARGET_DIR to keep one target directory between previews.
preview prefix:
    #!/usr/bin/env bash
    set -euo pipefail
    target="${CARGO_TARGET_DIR:-target}"
    packages=(-p gnoblin-core-impl -p gnoblin-std-impl -p gnoblin-services-impl -p gnoblin-bin -p gnoblinctl \
        -p xdg-desktop-portal-gnoblin -p pam-gnoblin-keyring -p xtask)
    for plugin in plugins/*/; do packages+=(-p "gnoblin-plugin-$(basename "$plugin")"); done
    cargo build --profile gate "${packages[@]}"
    cargo build --profile gate --manifest-path {{devkit_manifest}} --target-dir "$target"
    "$target/gate/xtask" dist install --profile gate --prefix "{{prefix}}"

# Build the workspace and install the debug build, with the bundled plugins, into target/prefix, so a nested session runs
# the default desktop: `GNOBLIN_BACKEND=nested target/prefix/bin/gnoblin`. Run it again after each build.
dev-install:
    cargo build --workspace
    cargo xtask dist install --prefix "{{justfile_directory()}}/target/prefix" --profile debug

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

# The Python SDK (`crates/gnoblin-python`, the module `gnoblin`) and the Node SDK (`crates/gnoblin-node`, the package
# `gnoblin`) are workspaces of their own with their own lockfiles, so the root recipes do not reach them (see "The Python
# and Node classes" in crates/gnoblin-sdkgen/DESIGN.md). They build into the root target directory, and `cargo xtask stage`
# makes each one's home under TARGET/debug/sdk, which `cargo xtask dist` installs under <libdir>/gnoblin. The Python recipes
# need maturin and a CPython 3.11 or later; the Node recipes need Node 24 and npm.
python_manifest := "crates/gnoblin-python/Cargo.toml"
node_manifest := "crates/gnoblin-node/Cargo.toml"

# Fail if any file of the Python SDK's workspace is not rustfmt-clean.
python-sdk-fmt-check:
    cargo fmt --manifest-path {{python_manifest}} --all --check

# Lint every target of the Python SDK's workspace.
python-sdk-clippy:
    cargo clippy --manifest-path {{python_manifest}} --all-targets --locked --target-dir "${CARGO_TARGET_DIR:-target}" -- --deny warnings

# Build the Python SDK with maturin (the wheel in TARGET/wheels, the module in TARGET/debug, the stubs in
# TARGET/debug/python-stubs), then stage its home: TARGET/debug/sdk/python holds `gnoblin.abi3.so` and `gnoblin-stubs/`.
python-sdk:
    #!/usr/bin/env bash
    set -euo pipefail
    target="$(realpath -m "${CARGO_TARGET_DIR:-target}")"
    rm -rf "$target/wheels" "$target/debug/python-stubs"
    (
        cd crates/gnoblin-python
        CARGO_TARGET_DIR="$target" maturin build --locked --out "$target/wheels"
        CARGO_TARGET_DIR="$target" maturin generate-stubs --out "$target/debug/python-stubs"
    )
    CARGO_TARGET_DIR="$target" cargo xtask stage --sdks

# Check the staged Python SDK the way a plugin's process loads it (PYTHONPATH=TARGET/debug/sdk/python): the module records no
# NEEDED entry for a libgnoblin-* library, it imports with every class, a call outside a plugin fails with `not running as a
# plugin`, and the stubs declare every class and function of the module.
python-sdk-smoke:
    #!/usr/bin/env bash
    set -euo pipefail
    home="$(realpath -m "${CARGO_TARGET_DIR:-target}")/debug/sdk/python"
    module="$home/gnoblin.abi3.so"
    if readelf -d "$module" | grep -E 'NEEDED.*libgnoblin'; then
        echo "python-sdk-smoke: $module needs a libgnoblin library; the module serves the plugin API over the bridge" >&2
        exit 1
    fi
    readelf -d "$module" | grep NEEDED
    tests="$PWD/crates/gnoblin-python/tests"
    cd /
    env -u GNOBLIN_PLUGIN_FD PYTHONPATH="$home" python3 "$tests/import_smoke.py"
    PYTHONPATH="$home" python3 "$tests/stubs_check.py" "$home"

# The Python SDK's whole gate.
python-sdk-ci: python-sdk-fmt-check python-sdk-clippy python-sdk python-sdk-smoke

# Fail if any file of the Node SDK's workspace is not rustfmt-clean.
node-sdk-fmt-check:
    cargo fmt --manifest-path {{node_manifest}} --all --check

# Lint every target of the Node SDK's workspace.
node-sdk-clippy:
    cargo clippy --manifest-path {{node_manifest}} --all-targets --locked --target-dir "${CARGO_TARGET_DIR:-target}" -- --deny warnings

# Build the Node SDK with the napi-rs CLI (the addon, `index.js` and `index.d.ts` in TARGET/debug/node-addon), then stage its
# home: TARGET/debug/sdk/node/gnoblin is the package.
node-sdk:
    #!/usr/bin/env bash
    set -euo pipefail
    target="$(realpath -m "${CARGO_TARGET_DIR:-target}")"
    rm -rf "$target/debug/node-addon"
    (
        cd crates/gnoblin-node
        npm install --no-audit --no-fund
        CARGO_TARGET_DIR="$target" npx napi build --platform --output-dir "$target/debug/node-addon" -- --locked
    )
    CARGO_TARGET_DIR="$target" cargo xtask stage --sdks

# Check the staged Node SDK the way a plugin's process loads it (NODE_PATH=TARGET/debug/sdk/node for `require`): the addon
# records no NEEDED entry for a libgnoblin-* library, it loads with every class, a call outside a plugin fails with `not
# running as a plugin`, `index.d.ts` declares every export, and a TypeScript file that imports `gnoblin` passes
# `tsc --noEmit` and runs with Node's type stripping.
node-sdk-smoke:
    #!/usr/bin/env bash
    set -euo pipefail
    home="$(realpath -m "${CARGO_TARGET_DIR:-target}")/debug/sdk/node"
    addon="$(echo "$home"/gnoblin/gnoblin.*.node)"
    if readelf -d "$addon" | grep -E 'NEEDED.*libgnoblin'; then
        echo "node-sdk-smoke: $addon needs a libgnoblin library; the addon serves the plugin API over the bridge" >&2
        exit 1
    fi
    readelf -d "$addon" | grep NEEDED
    cd crates/gnoblin-node
    env -u GNOBLIN_PLUGIN_FD NODE_PATH="$home" node tests/require_smoke.js
    NODE_PATH="$home" node tests/typings_check.js
    # An ES module resolves `gnoblin` from node_modules only (NODE_PATH is for `require`), so the typed smoke runs from a
    # directory whose node_modules holds the staged package and the build tools' Node typings.
    scratch="$(mktemp -d)"
    trap 'rm -rf "$scratch"' EXIT
    mkdir "$scratch/node_modules"
    ln -s "$home/gnoblin" "$scratch/node_modules/gnoblin"
    ln -s "$PWD/node_modules/@types" "$scratch/node_modules/@types"
    cp tests/typed_smoke.mts tests/tsconfig.json "$scratch/"
    npx tsc -p "$scratch/tsconfig.json"
    (cd "$scratch" && env -u GNOBLIN_PLUGIN_FD node typed_smoke.mts)

# The Node SDK's whole gate.
node-sdk-ci: node-sdk-fmt-check node-sdk-clippy node-sdk node-sdk-smoke

# Build and stage both language SDKs: what a Python, JavaScript or TypeScript plugin imports.
sdks: python-sdk node-sdk

# Type-check example 52 (TypeScript) with `tsc --noEmit` against the staged Node SDK's `index.d.ts`, through a tsconfig that
# extends the example's own and maps `gnoblin` to the staged package (whose typings use Node's). `just node-sdk` stages it
# and installs `tsc` and Node's typings.
example-typecheck:
    #!/usr/bin/env bash
    set -euo pipefail
    home="$(realpath -m "${CARGO_TARGET_DIR:-target}")/debug/sdk/node/gnoblin"
    example="$PWD/examples/52-typescript"
    scratch="$(mktemp -d)"
    trap 'rm -rf "$scratch"' EXIT
    types="$PWD/crates/gnoblin-node/node_modules/@types"
    printf '{"extends": "%s/tsconfig.json", "compilerOptions": {"paths": {"gnoblin": ["%s/index.d.ts"]}, "typeRoots": ["%s"]}, "include": ["%s/*.ts"]}\n' \
        "$example" "$home" "$types" "$example" > "$scratch/tsconfig.json"
    crates/gnoblin-node/node_modules/.bin/tsc -p "$scratch/tsconfig.json"
    echo "example-typecheck: examples/52-typescript passes tsc --noEmit against $home/index.d.ts"

# Run a Python, an asyncio Python, a JavaScript and a TypeScript program plugin in a real headless session, which finds the SDK
# homes staged by `just python-sdk` and `just node-sdk` beside its binary and puts them on each program's path: each says it
# runs from its own process, its timer runs, and `gnoblinctl plugin call` gets its export's answer.
sdk-session-smoke:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo build -p gnoblin-bin -p gnoblinctl
    cargo xtask stage
    bin="$(realpath -m "${CARGO_TARGET_DIR:-target}")/debug"
    root="$(mktemp -d)"
    pid=""
    trap '[ -n "$pid" ] && kill "$pid" 2>/dev/null; wait 2>/dev/null; rm -rf "$root"' EXIT
    mkdir -p "$root"/{config/gnoblin,data,share,cache,home,state,live}
    cp crates/gnoblin-python/tests/session_plugin.py crates/gnoblin-python/tests/session_plugin_async.py "$root/live/"
    cp crates/gnoblin-node/tests/session_plugin.js crates/gnoblin-node/tests/session_plugin.mts "$root/live/"
    {
        printf 'py-smoke {\n    path "%s"\n}\n' "$root/live/session_plugin.py"
        printf 'py-async-smoke {\n    path "%s"\n}\n' "$root/live/session_plugin_async.py"
        printf 'js-smoke {\n    path "%s"\n}\n' "$root/live/session_plugin.js"
        printf 'ts-smoke {\n    path "%s"\n}\n' "$root/live/session_plugin.mts"
    } > "$root/config/gnoblin/config.kdl"
    session=(env -u WAYLAND_DISPLAY -u GNOBLIN_CONFIG -u LD_LIBRARY_PATH XDG_RUNTIME_DIR="$root" XDG_STATE_HOME="$root/state"
        XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" XDG_DATA_DIRS="$root/share" XDG_CACHE_HOME="$root/cache"
        HOME="$root/home" GNOBLIN_IPC_SOCKET="$root/ipc.sock" GNOBLIN_BACKEND=headless GNOBLIN_LOG=info GNOBLIN_LOG_FORMAT=plain)
    "${session[@]}" "$bin/gnoblin" --role compositor > "$root/log" 2>&1 &
    pid=$!
    lines=("py-smoke: running as process" "py-async-smoke: running as process" "py-async-smoke: a timer of the loop ran"
        "js-smoke: running as process" "js-smoke: a timer of the event loop ran"
        "ts-smoke: running as process" "ts-smoke: a timer of the event loop ran")
    for line in "${lines[@]}"; do
        for _ in $(seq 100); do grep -q "$line" "$root/log" && break; sleep 0.2; done
        if ! grep -q "$line" "$root/log"; then
            echo "sdk-session-smoke: no \"$line\" in the session's log:" >&2
            cat "$root/log" >&2
            exit 1
        fi
    done
    grep -E "(py|py-async|js|ts)-smoke: " "$root/log"
    "${session[@]}" "$bin/gnoblinctl" plugin list
    for plugin in py-smoke py-async-smoke js-smoke ts-smoke; do
        answer="$("${session[@]}" "$bin/gnoblinctl" plugin call "$plugin::count" a b c)"
        echo "$plugin::count a b c -> $answer"
        [ "$answer" = 3 ] || { echo "sdk-session-smoke: $plugin::count answered \"$answer\", not 3" >&2; cat "$root/log" >&2; exit 1; }
    done

# Syntax checks of the scripts and the tests of the package repository tool (tests/check-fast.sh). They need no build.
script-tests:
    tests/check-fast.sh

# The root workspace's whole gate, in the order that fails fastest.
workspace-ci: fmt-check build clippy test deps sdk-check logging no-ui docs-coverage-fail abi-check native-libs gen-sdks-check deny

# Everything CI runs: the root workspace, the devkit workspace, the core build with no std providers, and the published SDK
# built from its packages outside the repository.
ci: workspace-ci devkit-ci core-only sdk-consumer
