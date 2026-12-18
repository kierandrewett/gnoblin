//! Workspace automation: dependency-rule checks over `cargo metadata` and the code generation the schema drives.

mod abi_check;
mod allow;
mod compat_report;
mod deps;
mod dist;
mod dist_check;
mod docs_blocks;
mod docs_coverage;
mod docs_examples;
mod elf;
mod gen_proto;
mod gen_sdks;
mod golden;
mod logging;
mod metadata;
mod native_libs;
mod no_ui;
mod profiles;
mod protocol_crates;
mod sdk_check;
mod sdk_render;
mod set_version;
mod stage;
#[cfg(test)]
mod test_fixtures;
mod watch_plugin;

// The C-type grammar and the header renderer live in the generator library, which needs them to read the ABIs; the commands here
// keep their `crate::abi_c` spelling.
pub(crate) use gnoblin_sdkgen::abi_c;

use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask <subcommand>

subcommands:
  deps               check the workspace dependency rules,
                     and that no Cargo profile sets panic = abort
  native-libs       fail on a -sys crate in a lock file whose system packages the CI install list lacks
  gen-proto          write the generated .proto text to target/gen-proto, to read
  compat-report      print every compat adapter's declared support matrix
  no-ui              fail on a UI library outside plugins/<name>, a schema class named after drawn UI, or a package
                     named after a shell; see xtask/src/no_ui.rs
  logging            fail on a direct logging-crate dependency or a stock print in library code
  docs-coverage [--fail] [--counts]
                     count the schema tables (classes, properties, methods, parameters, signals, signal fields, variants,
                     enums, enum values, callbacks) that have no description comment, and the files without a title;
                     report-only, or with --fail exit 1 on a gap; see xtask/src/docs_coverage.rs
  docs-examples [--out DIR] [PAGE.md ...]
                     cargo check every fenced Rust example of docs/ against the SDK crates; a failure
                     names the page and the line; see xtask/src/docs_examples.rs
  compat-report --json  the same report as JSON
  dist install|uninstall --prefix P [--destdir D] [--profile NAME] [--libdir NAME]
                     install or remove the session tree; see xtask/src/dist.rs
  dist-check ...     check an installed or staged tree: core SONAME and exports, NEEDED entries and how they resolve,
                     links, header, pkg-config, manifest and layout, glibc floor; see xtask/src/dist_check.rs
  watch-plugin PROJECT [--once] [--release] [--debounce MS] [-- CARGO_ARGS...]
                     rebuild a native plugin project when its source changes, so a compositor watching the library reloads it;
                     a failed build leaves the library and prints the compiler's output; see xtask/src/watch_plugin.rs
  stage [--release | --profile NAME] [--no-build]
                     build gnoblin-core-impl and name it libgnoblin-core.so.1 beside the binary, so `cargo build -p gnoblin-bin`
                     output runs; see xtask/src/stage.rs
  abi-check [--update]  fail when crates/gnoblin-core-abi/abi.lock or crates/gnoblin-std-abi/abi.lock and its ABI crate
                     disagree, or a released entry changed
  abi-header [--std] [--out FILE]  write the C header generated from the ABI crate (include/gnoblin/core.h, or std.h
                     with --std)
  gen-sdks [--out DIR] [--check] [--update] [--target NAME]
                     write a readable copy of every generated SDK file to target/sdk; --check proves the generator renders
                     deterministically and the public surface and the C ABI match their locks; --update
                     records an additive change in crates/gnoblin-schema/schema/lock; see xtask/src/gen_sdks.rs
  protocol-crates [--check]  write the manifests of the Wayland protocol crates (crates/protocols) and their aggregate from
                     xtask/protocols.toml, or with --check fail when a generated file is stale or the table and the tree differ
  sdk-check [--crates DIR | --list]
                     fail when the published Rust SDK crates are not one set crates.io takes: the workspace version, exact
                     pins between them, no path or git dependencies, the release order, crates.io metadata, licences, the
                     docs.rs feature lists, the ABI major and fresh generated files; --crates DIR also checks the .crate files
                     there, and --list prints the crates in release order; see xtask/src/sdk_check.rs
  sdk-render [--check]
                     write the generated files of the gnoblin crate (crates/gnoblin/src/generated) from the schema and the ABI
                     crates, or with --check fail when they are stale; see xtask/src/sdk_render.rs
  set-version VERSION
                     set the Gnoblin version, which the SDK crates carry: the workspace version, the exact pins of the
                     SDK crates, the separate workspaces that copy it and their lockfiles; see xtask/src/set_version.rs";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(subcommand) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest: Vec<String> = args.collect();
    match (subcommand.as_str(), rest.as_slice()) {
        ("deps", []) => deps_command(),
        ("gen-proto", []) => gen_proto::run(),
        ("gen-sdks", _) => gen_sdks::run(&rest),
        ("protocol-crates", _) => protocol_crates::run(&rest),
        ("sdk-check", _) => sdk_check::run(&rest),
        ("sdk-render", _) => sdk_render::run(&rest),
        ("set-version", _) => set_version::run(&rest),
        ("logging", []) => logging::run(),
        ("native-libs", []) => native_libs::run(),
        ("stage", _) => stage::run(&rest),
        ("watch-plugin", _) => watch_plugin::run(&rest),
        ("docs-coverage", _) => docs_coverage::run(&rest),
        ("docs-examples", _) => docs_examples::run_examples(&rest),
        ("compat-report", []) => compat_report::run(false),
        ("compat-report", [flag]) if flag == "--json" => compat_report::run(true),
        ("no-ui", []) => no_ui::run(),
        ("dist", _) => dist::run(&rest),
        ("dist-check", _) => dist_check::run(&rest),
        ("abi-check", _) => abi_check::run_check(&rest),
        ("abi-header", _) => abi_check::run_header(&rest),
        ("deps" | "gen-proto" | "no-ui" | "compat-report" | "logging" | "native-libs", _) => {
            usage_error("unexpected argument")
        }
        (other, _) => usage_error(&format!("unknown subcommand `{other}`")),
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("[xtask] {message}");
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Load the workspace graph (with the devkit's own workspace) and report every dependency-rule violation.
///
/// The graph comes from the tree `cargo xtask` was run in, so a lane checks its
/// own checkout rather than whichever checkout the binary was last built from.
/// Failures are reported as data rather than panics so CI prints one line per
/// broken edge, and so the fix names the crate pair that has to change.
fn deps_command() -> ExitCode {
    let graph = match deps::load(Path::new(".")) {
        Ok(graph) => graph,
        Err(error) => {
            eprintln!("[deps] {error}");
            return ExitCode::from(2);
        }
    };
    let mut violations: Vec<String> = deps::check(&graph).iter().map(ToString::to_string).collect();
    match profiles::check(Path::new(".")) {
        Ok(aborting) => violations.extend(aborting.into_iter().map(|line| format!("[profile-unwind] {line}"))),
        Err(error) => {
            eprintln!("[deps] {error}");
            return ExitCode::from(2);
        }
    }
    if violations.is_empty() {
        println!(
            "[deps] {} packages checked, no violations (panic strategy: unwind)",
            graph.packages.len()
        );
        return ExitCode::SUCCESS;
    }
    for violation in &violations {
        println!("[deps] {violation}");
    }
    eprintln!("[deps] {} violation(s) in dependency rules", violations.len());
    ExitCode::FAILURE
}
