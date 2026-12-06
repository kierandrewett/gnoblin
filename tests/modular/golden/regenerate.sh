#!/usr/bin/env bash
# Builds the golden plugins of example 12 and records them in golden.lock. AN OWNER RUNS THIS, and only when the golden set has
# to change; nothing in CI does, and a pull request that changes bin/ or golden.lock is reviewed as an ABI change.
#
#   GNOBLIN_GOLDEN_OWNER=yes tests/modular/golden/regenerate.sh           build and write bin/ and golden.lock
#   tests/modular/golden/regenerate.sh --check                            build into a scratch directory and say whether the
#                                                                         stored binaries are what this toolchain makes
#
# Why it exists: example 12 proves a plugin binary built for ABI 1.0 keeps running on later libraries. That proof is worth
# something only while the binaries are the ones built against ABI 1.0, so they are stored, hashed, and not rebuilt by the
# test. Regenerate only to start the golden set (the first ABI commit) or when a toolchain change makes the stored files
# unusable. Never to make a failing test pass: a failure means the new core broke an old plugin. (After ABI 1.0 ships and a
# later minor is released, a golden of that minor is added beside these with the same recipe, and these are kept.)
#
# The effects plugin is the exception to "built from the SDK of base": it is built in a detached worktree of base with
# effects-sdk.patch applied, which takes the fields appended after `colour` (shader: `source`, `params`, `n_params`; program:
# `program`, `n_program`, `pad`) out of `GnoblinEffect` and the SDK lines that fill them, so the struct is the 104 bytes it was
# before it grew. It exists to show that a plugin built before a field
# was appended to a struct passed as an array runs on the library that has the field (crates/gnoblin-core-abi/DESIGN.md). Its
# source is the one in this directory; only the struct it was compiled with is the old one. The patched tree is never committed.
#
# Recipe (what makes the files small and the build repeatable on one toolchain):
#   - a workspace of its own (Cargo.toml here), `--release`, opt-level s, fat LTO, one codegen unit, symbols stripped (the
#     dynamic table stays: `nm -D` shows `gnoplugin_entry_v1` alone), `panic = unwind` (the SDK refuses abort);
#   - the repository's Cargo.lock seeds the dependency versions (copied in, removed after);
#   - `--remap-path-prefix` removes the checkout and cargo home paths, `--build-id=none` removes the build id, and
#     SOURCE_DATE_EPOCH is 0, so the file does not name the machine that made it.
# Two builds on one machine and toolchain produce the same bytes (`--check` says so); another linker may not, which is why the
# test and `cargo xtask abi-check` verify the stored hash and do not rebuild.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
mode="write"
case "${1:-}" in
    "") ;;
    --check) mode="check" ;;
    *)
        echo "usage: $0 [--check]" >&2
        exit 2
        ;;
esac
if [ "$mode" = write ] && [ "${GNOBLIN_GOLDEN_OWNER:-}" != yes ]; then
    echo "regenerate.sh: the golden plugins are replaced by an owner only; set GNOBLIN_GOLDEN_OWNER=yes (see the header)" >&2
    exit 1
fi

# The SDK the effects plugin is built against: base with effects-sdk.patch (GnoblinEffect without its shader and program fields,
# 104 bytes).
effects_patch="$here/effects-sdk.patch"

scratch="$(mktemp -d)"
# The patched tree has a fixed path: cargo hashes a path dependency's location into its symbols, so a random directory would give
# other bytes on each build.
effects_tree="${TMPDIR:-/tmp}/gnoblin-golden-effects-base"
git -C "$root" worktree remove --force "$effects_tree" 2>/dev/null || rm -rf "$effects_tree"
trap 'git -C "$root" worktree remove --force "$effects_tree" 2>/dev/null; rm -rf "$scratch" "$effects_tree" "$here/Cargo.lock"' EXIT
cp "$root/Cargo.lock" "$here/Cargo.lock"

cargo_home="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="--remap-path-prefix=$scratch=/scratch --remap-path-prefix=$root=/gnoblin --remap-path-prefix=$cargo_home=/cargo -C link-arg=-Wl,--build-id=none"
export SOURCE_DATE_EPOCH=0
export CARGO_INCREMENTAL=0
# plugincheck disable=SC2086
cargo build --release --manifest-path "$here/Cargo.toml" -p gnoblin-golden-core-plugin -p gnoblin-golden-std-plugin \
    --target-dir "$scratch/target" ${GNOBLIN_GOLDEN_CARGO_ARGS:-} >&2

# The effects plugin, against the patched SDK: a detached worktree of HEAD (the tree base names) with effects-sdk.patch applied, this
# directory's workspace and plugin copied over it, and the repository's Cargo.lock seeding the versions.
git -C "$root" worktree prune
git -C "$root" worktree add --detach -q "$effects_tree" HEAD
git -C "$effects_tree" apply "$effects_patch"
cp -a "$here/Cargo.toml" "$here/effects-plugin" "$effects_tree/tests/modular/golden/"
cp "$effects_tree/Cargo.lock" "$effects_tree/tests/modular/golden/Cargo.lock"
RUSTFLAGS="--remap-path-prefix=$scratch=/scratch --remap-path-prefix=$effects_tree=/gnoblin --remap-path-prefix=$cargo_home=/cargo -C link-arg=-Wl,--build-id=none" \
    cargo build --release --manifest-path "$effects_tree/tests/modular/golden/Cargo.toml" -p gnoblin-golden-effects-plugin \
    --target-dir "$scratch/target-effects" ${GNOBLIN_GOLDEN_CARGO_ARGS:-} >&2

core="libgolden_core_plugin.so"
std="libgolden_std_plugin.so"
effects="libgolden_effects_plugin.so"
built() { if [ "$1" = "$effects" ]; then echo "$scratch/target-effects/release/$1"; else echo "$scratch/target/release/$1"; fi; }

if [ "$mode" = check ]; then
    status=0
    for file in "$core" "$std" "$effects"; do
        if cmp -s "$(built "$file")" "$here/bin/$file"; then
            echo "$file: the stored binary is what this toolchain builds"
        else
            echo "$file: differs from the stored binary (another toolchain or linker, or the SDK sources changed since golden.lock's base)"
            status=1
        fi
    done
    exit "$status"
fi

mkdir -p "$here/bin"
cp "$(built "$core")" "$here/bin/$core"
cp "$(built "$std")" "$here/bin/$std"
cp "$(built "$effects")" "$here/bin/$effects"
chmod 0644 "$here/bin/$core" "$here/bin/$std" "$here/bin/$effects"

abi_of() { sed -n 's/^abi \([0-9][0-9]*\.[0-9][0-9]*\)$/\1/p' "$root/$1" | head -n 1; }
line_for() {
    local kind="$1" file="$2"
    printf 'plugin %s bin/%s %s %s\n' "$kind" "$file" "$(sha256sum "$here/bin/$file" | cut -d' ' -f1)" "$(stat -c %s "$here/bin/$file")"
}
# The commit of the libraries' sources the SDK crates were compiled from. A build on a box that holds the published base plus a
# delta names the base in GNOBLIN_GOLDEN_BASE; otherwise it is HEAD.
base="${GNOBLIN_GOLDEN_BASE:-$(git -C "$root" rev-parse HEAD)}"
# The hash of the schema catalog the core is built with (`gnoblin_catalog_hash`): gnoblin-core-impl's build script writes it, so a
# check of that crate in a scratch target makes it.
cargo check -q -p gnoblin-core-impl --manifest-path "$root/Cargo.toml" --target-dir "$scratch/target-core" >&2
catalog="$(sed -n 's/^pub(crate) const CATALOG_HASH: u64 = \(0x[0-9a-f]*\);$/\1/p' "$scratch"/target-core/debug/build/gnoblin-core-impl-*/out/catalog_data.rs | head -n 1)"
{
    echo "# The golden plugins of example 12: binaries built once against the ABI named here and run, unchanged, against every later"
    echo "# core and std library. Written by regenerate.sh; reviewed like source. \`cargo xtask abi-check\` verifies the hashes and the"
    echo "# dynamic facts of the files (NEEDED, exports) on every run, and the modular tests run them in real sessions."
    echo "# A line is \`plugin <kind> <path> <sha256> <bytes>\`."
    echo "core-abi $(abi_of crates/gnoblin-core-abi/abi.lock)"
    echo "std-abi $(abi_of crates/gnoblin-std-abi/abi.lock)"
    echo "base $base"
    echo "catalog $catalog"
    echo "toolchain $(rustc --version)"
    line_for core-only "$core"
    line_for std "$std"
    echo "# The effects plugin links the SDK of base with effects-sdk.patch: GnoblinEffect before it grew its shader and program fields (104 bytes)."
    line_for core-only "$effects"
} >"$here/golden.lock"
echo "wrote golden.lock and bin/ (SDK sources of $base)" >&2
