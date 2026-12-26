#!/usr/bin/env bash
# Build new plugins against the Rust SDK, the way an author with no Gnoblin checkout does.
#
# CRATE_DIR holds the .crate files `just sdk-package` leaves (the dry-run publish of the SDK crates). The script unpacks
# them in a temporary folder outside any checkout, makes new crates there that depend on `gnoblin = "=<version>"` from
# crates.io, and points `[patch.crates-io]` at the unpacked packages, so no file of the source tree takes part. With
# `--published VERSION` there is nothing to unpack and no patch: the crates come from crates.io itself, as an author
# gets them after a release. Cargo runs with a CARGO_HOME of its own, so no registry cache or configuration of the
# machine takes part either. Rust is whatever toolchain rustup picks outside a project (set RUSTUP_TOOLCHAIN to choose
# one).
#
# It builds four plugins: the default features (stdlib), `default-features = false` (the core alone), `services` without
# stdlib, and a `program` binary in a crate of its own (Cargo unifies features within one build). Each library must record
# NEEDED for exactly the Gnoblin libraries it uses, carry no RPATH or RUNPATH, name no build folder and export the plugin
# entry. The program must link no Gnoblin library.
#
# Usage: scripts/ci/sdk-consumer.sh CRATE_DIR
#        scripts/ci/sdk-consumer.sh --published VERSION
set -euo pipefail

usage() {
    echo "usage: $0 CRATE_DIR | --published VERSION" >&2
    exit 2
}

fail() {
    echo "[sdk-consumer] $*" >&2
    exit 1
}

crate_dir=""
if [ "$#" -eq 2 ] && [ "$1" = --published ]; then
    version=$2
    [ -n "$version" ] || usage
elif [ "$#" -eq 1 ] && [ -d "$1" ]; then
    crate_dir=$(cd -- "$1" && pwd)
    shopt -s nullglob
    umbrella=("$crate_dir"/gnoblin-[0-9]*.crate)
    [ "${#umbrella[@]}" -eq 1 ] || fail "expected one gnoblin-<version>.crate in $crate_dir, found ${#umbrella[@]}"
    version=$(basename -- "${umbrella[0]}" .crate)
    version=${version#gnoblin-}
else
    usage
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/crates" "$work/cargo-home"
export CARGO_HOME="$work/cargo-home"
export CARGO_TARGET_DIR="$work/target"
unset RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_ENCODED_RUSTFLAGS

# Unpack each package and check that it carries its README and both licence texts as files of its own.
patch=""
if [ -n "$crate_dir" ]; then
    for crate in "$crate_dir"/gnoblin*-"$version".crate; do
        tar -xzf "$crate" -C "$work/crates"
        package=$(basename -- "$crate" .crate)
        name=${package%-"$version"}
        for file in README.md LICENSE-MIT LICENSE-APACHE; do
            if [ ! -f "$work/crates/$package/$file" ] || [ -L "$work/crates/$package/$file" ]; then
                fail "$package.crate has no $file of its own"
            fi
        done
        patch+="$name = { path = \"$work/crates/$package\" }"$'\n'
    done
    echo "[sdk-consumer] unpacked $(printf '%s' "$patch" | grep -c .) packages at $version into $work/crates"
else
    echo "[sdk-consumer] building against the SDK at $version as published on crates.io"
fi

# new_crate NAME KIND DEPENDENCY: a crate in $work/NAME that depends on gnoblin from crates.io, patched to the packages
# when there are any.
new_crate() {
    local name=$1 kind=$2 dependency=$3
    mkdir -p "$work/$name/src"
    {
        printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2024"\npublish = false\n\n' "$name"
        if [ "$kind" = lib ]; then
            printf '[lib]\ncrate-type = ["cdylib"]\n\n'
        fi
        printf '[dependencies]\ngnoblin = %s\n\n' "$dependency"
        if [ -n "$patch" ]; then
            printf '[patch.crates-io]\n%s\n' "$patch"
        fi
        printf '[workspace]\n'
    } >"$work/$name/Cargo.toml"
}

core_source='use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.bind("Super+t", |g| g.spawn(["foot"]))?;
    g.log("consumer is running");
    Ok(())
}
'

std_source='use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{Desks, WorkspacePolicy, WorkspacePolicyMode};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    Desks::get(&objects)?.set_workspaces(&WorkspacePolicy {
        mode: WorkspacePolicyMode::PerOutput,
        ..WorkspacePolicy::default()
    })?;
    g.log("consumer is running");
    Ok(())
}
'

services_source='use gnoblin::Gnoblin;
use gnoblin::services::power::Power;
use gnoblin::services::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let power = Power::get(&g.objects()?.services()?)?;
    g.log(&format!("on battery: {}", power.on_battery()?));
    Ok(())
}
'

# check_elf FILE ENTRY EXPECTED_LIBRARY...: NEEDED names exactly the expected Gnoblin libraries, there is no run path and no
# build folder, and with ENTRY=yes the plugin entry is exported.
check_elf() {
    local file=$1 entry=$2
    shift 2
    local dynamic needed expected
    dynamic=$(readelf -d "$file")
    needed=$(printf '%s\n' "$dynamic" | sed -n 's/.*(NEEDED).*\[\(libgnoblin-[^]]*\)\].*/\1/p' | sort | xargs)
    expected=$(for library in "$@"; do echo "$library"; done | sort | xargs)
    [ "$needed" = "$expected" ] || fail "$file needs '$needed' of Gnoblin, expected '$expected'"
    if printf '%s\n' "$dynamic" | grep -Eq '\((RPATH|RUNPATH)\)'; then
        fail "$file has a run path: $(printf '%s\n' "$dynamic" | grep -E '\((RPATH|RUNPATH)\)')"
    fi
    if printf '%s\n' "$dynamic" | grep -Fq "$work"; then
        fail "$file names the build folder in its dynamic section"
    fi
    if [ "$entry" = yes ] && ! nm -D --defined-only "$file" | grep -qw gnoplugin_entry_v1; then
        fail "$file does not export gnoplugin_entry_v1"
    fi
    echo "[sdk-consumer] $(basename -- "$file"): NEEDED ${needed:-no Gnoblin library}, no run path"
}

# gnoblin_crates NAME: the gnoblin crates in the plugin's normal and build dependencies, which must be `gnoblin` and its macros
# alone: every other part of the SDK is inside `gnoblin`, and nothing generates code in the author's build.
gnoblin_crates() {
    local crates
    crates=$(cd "$work/$1" && cargo tree --quiet --edges normal,build --prefix none | cut -d' ' -f1 | grep '^gnoblin' | sort -u | xargs)
    [ "$crates" = "gnoblin gnoblin-macros" ] || fail "$1 depends on the gnoblin crates '$crates', expected 'gnoblin gnoblin-macros'"
}

# plugin NAME DEPENDENCY SOURCE EXPECTED_LIBRARY...
plugin() {
    local name=$1 dependency=$2 source=$3
    shift 3
    new_crate "$name" lib "$dependency"
    printf '%s' "$source" >"$work/$name/src/lib.rs"
    echo "[sdk-consumer] cargo build: $name (gnoblin = $dependency)"
    (cd "$work/$name" && cargo build --quiet)
    gnoblin_crates "$name"
    check_elf "$CARGO_TARGET_DIR/debug/lib${name//-/_}.so" yes "$@"
}

plugin consumer-default "\"=$version\"" "$std_source" libgnoblin-core.so.1 libgnoblin-std.so.1
plugin consumer-core "{ version = \"=$version\", default-features = false }" "$core_source" libgnoblin-core.so.1
plugin consumer-services "{ version = \"=$version\", default-features = false, features = [\"services\"] }" \
    "$services_source" libgnoblin-core.so.1 libgnoblin-services.so.1

new_crate consumer-program bin "{ version = \"=$version\", default-features = false, features = [\"program\"] }"
printf '%s' "$core_source" >"$work/consumer-program/src/main.rs"
echo "[sdk-consumer] cargo build: consumer-program (feature program)"
(cd "$work/consumer-program" && cargo build --quiet)
check_elf "$CARGO_TARGET_DIR/debug/consumer-program" no

if [ -n "$crate_dir" ]; then
    echo "[sdk-consumer] the packaged SDK at $version builds plugins outside the repository"
else
    echo "[sdk-consumer] the SDK at $version from crates.io builds plugins outside the repository"
fi
