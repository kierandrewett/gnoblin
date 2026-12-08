//! `cargo xtask stage`: make the build tree runnable by naming the core library the way the binary records it.
//!
//! `gnoblin` is linked against a stub that carries the SONAME `libgnoblin-core.so.1` (`crates/gnoblin-bin/build.rs`), so at run
//! time the dynamic loader looks that name up. Cargo writes the real library as `target/<profile>/deps/libgnoblin_core_impl.so`
//! whenever the crate is built, and uplifts a copy to `target/<profile>/libgnoblin_core_impl.so` only when the crate is a root of
//! the build; nothing builds it when only `cargo build -p gnoblin-bin` runs. This command builds `gnoblin-core-impl`, refuses a
//! library that `dist-check` would refuse, and links the `deps/` copy into the same directory as the binary under the two names a
//! consumer uses:
//!
//! ```text
//! target/<profile>/libgnoblin-core.so.1 -> deps/libgnoblin_core_impl.so   (the SONAME; the binary's $ORIGIN run path finds it)
//! target/<profile>/libgnoblin-core.so   -> libgnoblin-core.so.1           (the linker name, for GNOBLIN_CORE_LIB_DIR=target/<profile>)
//! target/<profile>/libwindow_menu.so                                       (each bundled plugin, as Cargo wrote it; nothing loads it from here)
//! ```
//!
//! The same is done for the std and services libraries (`libgnoblin-std.so.1`, `libgnoblin-services.so.1`). The links are
//! relative, so a rebuilt library is picked up without staging again, and the tree can be moved. The `deps/` copy is the one
//! target, because it is the one the build scripts of the three library crates link too (`gnoblin-*-impl/build.rs`, which rerun
//! whenever a test or build of one crate invalidates them): the loader maps what a link resolves to, and a tree whose core
//! resolves into `deps/` and whose std into the profile directory is a tree with two homes ("one mapping of std, beside the
//! core" fails). A test in this file keeps the three build scripts and this command on the same target. A workspace build makes
//! the SONAME links too; this command is the way to stage for `cargo build -p gnoblin`, which does not build the library, and
//! it is the check that what is staged is a shippable core. The bundled plugins
//! (`gnoblin_kdl::BUNDLED`) are built with it and checked to be there, and nothing else: the plugin host loads bundled plugins only
//! from an installed layout (`<libdir>/gnoblin/plugins`, which `cargo xtask dist` writes), and a build tree is not one (Cargo writes
//! the binary `gnoblin` where that directory would be). A test that runs them installs them in a prefix of its own.
//!
//! The language SDKs (`crates/gnoblin-python`, `crates/gnoblin-node`) build in workspaces of their own (`just python-sdk`,
//! `just node-sdk`). When one was built into this target directory, stage assembles its home under `<profile>/sdk/` (see
//! [`stage_sdks`]), which `cargo xtask dist` installs as `<libdir>/gnoblin/python` and `<libdir>/gnoblin/node`.
//!
//! ```text
//! cargo xtask stage [--release | --profile NAME] [--no-build] [--sdks]
//! ```
//!
//! `--profile` names the directory under the target directory (`debug`, the default, or `release`), as for `dist`.
//! `--no-build` stages what a build already wrote. `--sdks` stages the SDK homes alone, with no core: what the SDK recipes run.
//! `CARGO_TARGET_DIR` is honoured.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use gnoblin_core_abi as abi;

use crate::dist_check;
use crate::elf;

pub const USAGE: &str = "usage: cargo xtask stage [--release | --profile NAME] [--no-build] [--sdks]";

/// Where Cargo writes every library it links, under the profile directory. The SONAME links of the build tree resolve here, as the
/// links of the library crates' build scripts do.
const DEPS_DIR: &str = "deps";

/// The target of a SONAME link for the library Cargo wrote as `built`: `deps/<built>`, relative to the profile directory.
fn deps_target(built: &str) -> String {
    format!("{DEPS_DIR}/{built}")
}

/// What cargo names the core's `cdylib`.
const BUILT_NAME: &str = "libgnoblin_core_impl.so";
/// The linker name of the core: what `-lgnoblin-core` finds in a directory named by `GNOBLIN_CORE_LIB_DIR`.
const LINKER_NAME: &str = "libgnoblin-core.so";
/// What cargo names the std library's `cdylib`, and its linker name (`GNOBLIN_STD_LIB_DIR`).
const STD_BUILT_NAME: &str = "libgnoblin_std_impl.so";
const STD_LINKER_NAME: &str = "libgnoblin-std.so";
/// What cargo names the services library's `cdylib`, and its linker name (`GNOBLIN_SERVICES_LIB_DIR`).
const SERVICES_BUILT_NAME: &str = "libgnoblin_services_impl.so";
const SERVICES_LINKER_NAME: &str = "libgnoblin-services.so";

#[derive(Debug, PartialEq, Eq)]
struct StageOptions {
    /// The directory under the target directory the build writes to.
    profile: String,
    build: bool,
    /// Stage the language SDKs' homes alone.
    sdks_only: bool,
    target_dir: PathBuf,
}

fn parse(args: &[String], target_dir: PathBuf) -> Result<StageOptions, String> {
    let mut profile = "debug".to_owned();
    let mut build = true;
    let mut sdks_only = false;
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--release" => "release".clone_into(&mut profile),
            "--profile" => profile = rest.next().cloned().ok_or("`--profile` needs a value")?,
            "--no-build" => build = false,
            "--sdks" => sdks_only = true,
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    if profile.is_empty() || profile.contains('/') {
        return Err(format!("profile `{profile}` is not a directory name"));
    }
    Ok(StageOptions {
        profile,
        build,
        sdks_only,
        target_dir,
    })
}

/// The cargo arguments that select the profile whose output directory is `profile`.
fn cargo_profile_args(profile: &str) -> Vec<String> {
    match profile {
        "debug" => Vec::new(),
        "release" => vec!["--release".to_owned()],
        other => vec!["--profile".to_owned(), other.to_owned()],
    }
}

fn build(options: &StageOptions) -> Result<(), String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let run = |packages: &[String]| -> Result<(), String> {
        let named: Vec<&str> = packages.iter().flat_map(|package| ["-p", package.as_str()]).collect();
        println!(
            "[stage] cargo build {} {}",
            named.join(" "),
            cargo_profile_args(&options.profile).join(" ")
        );
        let status = Command::new(&cargo)
            .arg("build")
            .args(&named)
            .args(cargo_profile_args(&options.profile))
            .status()
            .map_err(|error| format!("cannot run cargo: {error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("`cargo build {}` failed ({status})", named.join(" ")))
        }
    };
    // The bundled plugins are built beside the core, where `cargo xtask dist` and the tests' prefixes take them from.
    let mut packages: Vec<String> = ["gnoblin-core-impl", "gnoblin-std-impl", "gnoblin-services-impl"]
        .iter()
        .map(|package| (*package).to_owned())
        .collect();
    packages.extend(crate::dist::bundled_plugins().map(|(_, package, _)| package));
    run(&packages)
}

/// Checks that each bundled plugin Cargo wrote is in `dir`. A plugin that was not built is an error when `built` (the build just
/// ran), and skipped otherwise. Returns how many are there.
fn check_bundled(dir: &Path, built: bool) -> Result<usize, String> {
    let mut found = 0;
    for (name, package, file) in crate::dist::bundled_plugins() {
        if dir.join(&file).is_file() {
            found += 1;
        } else if built {
            return Err(format!(
                "{} was not built: the bundled plugin `{name}` is the package `{package}`",
                dir.join(&file).display()
            ));
        }
    }
    Ok(found)
}

/// Checks the library Cargo wrote in `dir/deps` and links it under the SONAME and the linker name. Returns the SONAME link.
fn stage_dir(dir: &Path) -> Result<PathBuf, String> {
    let built = dir.join(deps_target(BUILT_NAME));
    let core = elf::read(&built).map_err(|error| {
        format!(
            "{}: {error}; build it with `cargo build -p gnoblin-core-impl` (or drop `--no-build`)",
            built.display()
        )
    })?;
    let problems = dist_check::check_core(&core);
    if !problems.is_empty() {
        return Err(format!(
            "{} is not a shippable core, so it is not staged:\n  {}",
            built.display(),
            problems.join("\n  ")
        ));
    }
    let soname = dir.join(abi::SONAME);
    crate::dist::write_link(&soname, &deps_target(BUILT_NAME)).map_err(|error| error.to_string())?;
    crate::dist::write_link(&dir.join(LINKER_NAME), abi::SONAME).map_err(|error| error.to_string())?;
    Ok(soname)
}

/// Checks the std library Cargo wrote in `dir/deps`, if it wrote one, and links it under the SONAME and the linker name. `Ok(None)` is a
/// tree without it: a core-only tree is a supported one.
fn stage_std_dir(dir: &Path) -> Result<Option<PathBuf>, String> {
    let built = dir.join(deps_target(STD_BUILT_NAME));
    if !built.exists() {
        return Ok(None);
    }
    let std = elf::read(&built).map_err(|error| format!("{}: {error}", built.display()))?;
    let problems = dist_check::check_std_library(&std);
    if !problems.is_empty() {
        return Err(format!(
            "{} is not a shippable std library, so it is not staged:\n  {}",
            built.display(),
            problems.join("\n  ")
        ));
    }
    let soname = dir.join(dist_check::STD_SONAME);
    crate::dist::write_link(&soname, &deps_target(STD_BUILT_NAME)).map_err(|error| error.to_string())?;
    crate::dist::write_link(&dir.join(STD_LINKER_NAME), dist_check::STD_SONAME).map_err(|error| error.to_string())?;
    Ok(Some(soname))
}

/// Checks the services library Cargo wrote in `dir/deps`, if it wrote one, and links it under the SONAME and the linker name, as std is.
fn stage_services_dir(dir: &Path) -> Result<Option<PathBuf>, String> {
    let built = dir.join(deps_target(SERVICES_BUILT_NAME));
    if !built.exists() {
        return Ok(None);
    }
    let services = elf::read(&built).map_err(|error| format!("{}: {error}", built.display()))?;
    let problems = dist_check::check_services_library(&services);
    if !problems.is_empty() {
        return Err(format!(
            "{} is not a shippable services library, so it is not staged:\n  {}",
            built.display(),
            problems.join("\n  ")
        ));
    }
    let soname = dir.join(dist_check::SERVICES_SONAME);
    crate::dist::write_link(&soname, &deps_target(SERVICES_BUILT_NAME)).map_err(|error| error.to_string())?;
    crate::dist::write_link(&dir.join(SERVICES_LINKER_NAME), dist_check::SERVICES_SONAME)
        .map_err(|error| error.to_string())?;
    Ok(Some(soname))
}

/// The language SDKs' homes in a build tree, under the profile directory: `sdk/python` and `sdk/node`. `cargo xtask dist` installs
/// them as `<libdir>/gnoblin/python` and `<libdir>/gnoblin/node` (its `SdkHome` items). A build tree cannot put them under
/// `gnoblin/`, where an install does: Cargo writes the binary `gnoblin` there.
const SDK_DIR: &str = "sdk";
/// What Cargo names the Python module (`crates/gnoblin-python`, library `gnoblin`) in `deps/` when `maturin build` builds it into
/// this target directory (maturin takes it from there; Cargo does not copy it up), and the name it is staged under: the file
/// `import gnoblin` finds on the home's path, one module for every CPython from 3.11.
const PYTHON_BUILT_NAME: &str = "libgnoblin.so";
const PYTHON_MODULE_NAME: &str = "gnoblin.abi3.so";
/// Where `maturin generate-stubs` writes the module's stubs (`just python-sdk`), under the profile directory, and the stub-only
/// package (PEP 561) they are staged as beside the module, which type checkers find on the same path.
const PYTHON_STUBS_DIR: &str = "python-stubs/gnoblin";
const PYTHON_STUB_PACKAGE: &str = "gnoblin-stubs";
/// The line pyo3's introspection ends `__init__.pyi` with for the names it cannot describe. The one such name is `gnoblin.Error`:
/// `create_exception!` makes it, because a class can extend `Exception` under the stable ABI only from CPython 3.12 and the module
/// supports 3.11. Staging declares [`PYTHON_ERROR_STUB`] before that line, so a type checker knows the class and its `code` and
/// `target`; the `__getattr__` stays for any other name pyo3 cannot describe.
const PYTHON_UNDESCRIBED: &str = "def __getattr__(name: str) -> Incomplete: ...";
/// The stub of `gnoblin.Error`, as `crates/gnoblin-python/src/glue.rs` makes it.
const PYTHON_ERROR_STUB: &str = "class Error(Exception):
    r\"\"\"
    A call the session refused. `code` says why (`not_found`) and `target` names the call (`Workspace#3.name`).
    \"\"\"

    code: str
    target: str";
/// Where `napi build` writes the Node addon, its loader and its typings (`just node-sdk`), under the profile directory.
const NODE_BUILT_DIR: &str = "node-addon";
/// The package manifest of the Node SDK, staged with the addon.
const NODE_PACKAGE_JSON: &str = "crates/gnoblin-node/package.json";
/// The resolve hook Node imports before every JavaScript or TypeScript plugin (the session's `NODE_OPTIONS=--import=...`), so that
/// a bare `gnoblin` names the package in an ES module too; staged with the addon.
const NODE_REGISTER: &str = "crates/gnoblin-node/register.mjs";

/// Refuses a module that records a NEEDED entry for a Gnoblin library: the SDKs reach the session over the bridge (the `program`
/// feature), so a module that links a library was built without it and could not load in a plugin's process.
fn check_bridge_module(path: &Path) -> Result<(), String> {
    let module = elf::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    match module.needed.iter().find(|needed| needed.starts_with("libgnoblin")) {
        Some(needed) => Err(format!(
            "{} needs {needed}: an SDK module serves the plugin API over the bridge (feature `program`), so it is not staged",
            path.display()
        )),
        None => Ok(()),
    }
}

/// Makes `home` empty, so a file the last build had and this one has not does not stay.
fn fresh_dir(home: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(home) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", home.display())),
    }
    std::fs::create_dir_all(home).map_err(|error| format!("{}: {error}", home.display()))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to)
        .map(drop)
        .map_err(|error| format!("{} -> {}: {error}", from.display(), to.display()))
}

/// The files directly in `dir` whose names end with `suffix`, sorted.
fn files_ending(dir: &Path, suffix: &str) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry.map_err(|error| format!("{}: {error}", dir.display()))?.path();
        if path.is_file()
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(suffix))
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Assembles the home of each language SDK that was built into `dir` (`just python-sdk`, `just node-sdk`), from what the binding
/// tools wrote there, and says what it staged. An SDK that was not built is skipped: the session builds without them.
///
/// ```text
/// sdk/python/gnoblin.abi3.so                       PYTHONPATH=sdk/python: `import gnoblin`
/// sdk/python/gnoblin-stubs/{__init__,std,services}.pyi
/// sdk/node/gnoblin/{package.json,index.js,index.d.ts,gnoblin.<platform>.node}
/// sdk/node/gnoblin/register.mjs                    NODE_OPTIONS=--import=<it>: `import "gnoblin"` and `require("gnoblin")`
/// ```
fn stage_sdks(dir: &Path, repo: &Path) -> Result<Vec<String>, String> {
    let mut staged = Vec::new();
    let module = dir.join(deps_target(PYTHON_BUILT_NAME));
    if module.is_file() {
        check_bridge_module(&module)?;
        let stubs = dir.join(PYTHON_STUBS_DIR);
        let pyi = if stubs.is_dir() {
            files_ending(&stubs, ".pyi")?
        } else {
            Vec::new()
        };
        if pyi.is_empty() {
            return Err(format!(
                "{} has no stubs for {}: `maturin generate-stubs` writes them (`just python-sdk`)",
                stubs.display(),
                module.display()
            ));
        }
        let home = dir.join(SDK_DIR).join("python");
        fresh_dir(&home)?;
        copy(&module, &home.join(PYTHON_MODULE_NAME))?;
        let stub_home = home.join(PYTHON_STUB_PACKAGE);
        std::fs::create_dir_all(&stub_home).map_err(|error| format!("{}: {error}", stub_home.display()))?;
        for stub in &pyi {
            let name = stub.file_name().unwrap_or_default();
            if name == "__init__.pyi" {
                let text = std::fs::read_to_string(stub).map_err(|error| format!("{}: {error}", stub.display()))?;
                let described = describe_error(&text).ok_or_else(|| {
                    format!(
                        "{}: no `{PYTHON_UNDESCRIBED}` line to declare `Error` in",
                        stub.display()
                    )
                })?;
                let to = stub_home.join(name);
                std::fs::write(&to, described).map_err(|error| format!("{}: {error}", to.display()))?;
            } else {
                copy(stub, &stub_home.join(name))?;
            }
        }
        staged.push(format!(
            "{}: the Python SDK ({PYTHON_MODULE_NAME} and {} stubs); PYTHONPATH={} imports it",
            home.display(),
            pyi.len(),
            home.display()
        ));
    }
    let addon_dir = dir.join(NODE_BUILT_DIR);
    if addon_dir.join("index.js").is_file() {
        let addons = files_ending(&addon_dir, ".node")?;
        let [addon] = addons.as_slice() else {
            return Err(format!(
                "{} holds {} addons (`gnoblin.<platform>.node`); build it again with `just node-sdk`",
                addon_dir.display(),
                addons.len()
            ));
        };
        check_bridge_module(addon)?;
        let package = dir.join(SDK_DIR).join("node");
        let home = package.join("gnoblin");
        fresh_dir(&home)?;
        copy(&repo.join(NODE_PACKAGE_JSON), &home.join("package.json"))?;
        copy(&repo.join(NODE_REGISTER), &home.join("register.mjs"))?;
        for file in ["index.js", "index.d.ts"] {
            copy(&addon_dir.join(file), &home.join(file))?;
        }
        copy(addon, &home.join(addon.file_name().unwrap_or_default()))?;
        staged.push(format!(
            "{}: the Node SDK (the package `gnoblin`); NODE_OPTIONS=--import={} imports it",
            home.display(),
            home.join("register.mjs").display()
        ));
    }
    Ok(staged)
}

/// The module's stub `text` with the class `gnoblin.Error` declared before the `__getattr__` line pyo3 writes for the names it
/// cannot describe, or none when the line is not there: a change of pyo3's output must be looked at, not staged as it is.
fn describe_error(text: &str) -> Option<String> {
    let at = text.lines().position(|line| line.trim_end() == PYTHON_UNDESCRIBED)?;
    let mut lines: Vec<&str> = text.lines().collect();
    lines.splice(at..at, [PYTHON_ERROR_STUB, ""]);
    Some(lines.join("\n") + "\n")
}

pub fn run(args: &[String]) -> ExitCode {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| PathBuf::from("target"), PathBuf::from);
    let options = match parse(args, target_dir) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("[stage] {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let dir = options.target_dir.join(&options.profile);
    if options.sdks_only {
        return match stage_sdks(&dir, Path::new(".")) {
            Ok(staged) if staged.is_empty() => {
                eprintln!(
                    "[stage] no SDK was built in {}: `just python-sdk` or `just node-sdk` builds one",
                    dir.display()
                );
                ExitCode::FAILURE
            }
            Ok(staged) => {
                for line in staged {
                    println!("[stage] {line}");
                }
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("[stage] {message}");
                ExitCode::FAILURE
            }
        };
    }
    let staged = (|| {
        if options.build {
            build(&options)?;
        }
        let core = stage_dir(&dir)?;
        let std = stage_std_dir(&dir)?;
        if let Some(services) = stage_services_dir(&dir)? {
            println!(
                "[stage] {} -> {}: a plugin that uses services finds the library beside the core",
                services.display(),
                deps_target(SERVICES_BUILT_NAME)
            );
        }
        let bundled = check_bundled(&dir, options.build)?;
        println!(
            "[stage] {bundled} bundled plugin(s) built in {} (installed by `cargo xtask dist`, not loaded from here)",
            dir.display()
        );
        for line in stage_sdks(&dir, Path::new("."))? {
            println!("[stage] {line}");
        }
        if options.build && std.is_none() {
            return Err(format!(
                "{} was not built",
                dir.join(deps_target(STD_BUILT_NAME)).display()
            ));
        }
        Ok((core, std))
    })();
    match staged {
        Ok((soname, std)) => {
            println!(
                "[stage] {} -> {}: `gnoblin` in {} finds its core through $ORIGIN",
                soname.display(),
                deps_target(BUILT_NAME),
                soname
                    .parent()
                    .map_or_else(String::new, |dir| dir.display().to_string())
            );
            if let Some(std) = std {
                println!(
                    "[stage] {} -> {}: a std plugin finds the std library beside the core",
                    std.display(),
                    deps_target(STD_BUILT_NAME)
                );
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("[stage] {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::{cc, exports_source, good_core, good_std, scratch};

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn the_profile_is_a_directory_name_and_defaults_to_debug() {
        let target = PathBuf::from("target");
        assert_eq!(parse(&[], target.clone()).unwrap().profile, "debug");
        assert_eq!(parse(&args(&["--release"]), target.clone()).unwrap().profile, "release");
        assert_eq!(
            parse(&args(&["--profile", "ci"]), target.clone()).unwrap().profile,
            "ci"
        );
        assert!(!parse(&args(&["--no-build"]), target.clone()).unwrap().build);
        assert!(parse(&args(&["--profile"]), target.clone()).is_err());
        assert!(parse(&args(&["--profile", "a/b"]), target.clone()).is_err());
        assert!(parse(&args(&["--frob"]), target).is_err());
    }

    #[test]
    fn the_cargo_arguments_follow_the_directory() {
        assert!(cargo_profile_args("debug").is_empty());
        assert_eq!(cargo_profile_args("release"), ["--release"]);
        assert_eq!(cargo_profile_args("ci"), ["--profile", "ci"]);
    }

    /// A profile directory with `deps/` made, the way Cargo lays it out.
    fn profile_dir(name: &str) -> PathBuf {
        let dir = scratch(name);
        std::fs::create_dir(dir.join(DEPS_DIR)).unwrap();
        dir
    }

    #[test]
    fn a_built_core_is_linked_under_the_soname_and_the_linker_name() {
        let dir = profile_dir("stage");
        std::fs::rename(good_core(&dir), dir.join(deps_target(BUILT_NAME))).unwrap();
        let soname = stage_dir(&dir).unwrap();
        assert_eq!(soname, dir.join(abi::SONAME));
        assert_eq!(
            std::fs::read_link(&soname).unwrap(),
            Path::new("deps/libgnoblin_core_impl.so")
        );
        assert_eq!(
            std::fs::read_link(dir.join(LINKER_NAME)).unwrap(),
            Path::new(abi::SONAME)
        );
        // Staging again replaces the links, and the SONAME link resolves to the library itself.
        stage_dir(&dir).unwrap();
        assert!(elf::read(&soname).unwrap().soname.as_deref() == Some(abi::SONAME));
    }

    #[test]
    fn the_library_crates_build_scripts_link_what_stage_links() {
        // Each build script of a library crate links its SONAME to `deps/<built>`; a rerun of one after `cargo xtask stage` (a
        // `cargo test -p gnoblin-core-impl` does it) must leave the tree as stage made it, or the core and std end up in two
        // directories and the host finds one library "not beside the core".
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (package, built) in [
            ("gnoblin-core-impl", BUILT_NAME),
            ("gnoblin-std-impl", STD_BUILT_NAME),
            ("gnoblin-services-impl", SERVICES_BUILT_NAME),
        ] {
            let path = root.join("crates").join(package).join("build.rs");
            let source = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let call = format!("symlink(\"{}\"", deps_target(built));
            assert!(
                source.contains(&call),
                "{} must link its SONAME with `{call}`, the target `cargo xtask stage` uses",
                path.display()
            );
            let stray = source.matches("symlink(\"").count();
            assert_eq!(stray, 1, "{} makes one link, to the target stage uses", path.display());
        }
    }

    #[test]
    fn a_core_with_the_test_driver_or_a_missing_library_is_not_staged() {
        let dir = profile_dir("stage-bad");
        let missing = stage_dir(&dir).unwrap_err();
        assert!(missing.contains("cargo build -p gnoblin-core-impl"), "{missing}");

        cc(
            &dir,
            "driver.c",
            &exports_source("void gnoblin_test_main(void) {}\n", ""),
            &[
                "-shared",
                "-fPIC",
                "-Wl,-soname,libgnoblin-core.so.1",
                "-Wl,-z,nodelete",
                "-o",
                &deps_target(BUILT_NAME),
            ],
        );
        let refused = stage_dir(&dir).unwrap_err();
        assert!(refused.contains("gnoblin_test_main"), "{refused}");
        assert!(!dir.join(abi::SONAME).exists());
    }

    #[test]
    fn a_built_std_library_is_staged_beside_the_core_and_a_core_only_tree_is_fine() {
        let dir = profile_dir("stage-std");
        // The std library links the core under its linker name, which stays in the directory; the built copies are what stage.
        std::fs::copy(good_core(&dir), dir.join(deps_target(BUILT_NAME))).unwrap();
        let std = good_std(&dir);
        std::fs::rename(&std, dir.join(deps_target(STD_BUILT_NAME))).unwrap();
        assert_eq!(
            stage_std_dir(&scratch("stage-none")).unwrap(),
            None,
            "no std library, no std staging"
        );
        let soname = stage_std_dir(&dir).unwrap().expect("the std library was built");
        assert_eq!(soname, dir.join(dist_check::STD_SONAME));
        assert_eq!(
            std::fs::read_link(&soname).unwrap(),
            Path::new("deps/libgnoblin_std_impl.so")
        );
        // The process maps what the links resolve to, and the host wants std in the directory of the core: both resolve into
        // one directory (`deps/`), as they do after a build script of either crate reran.
        let core = stage_dir(&dir).unwrap();
        let home = |link: &Path| link.canonicalize().unwrap().parent().unwrap().to_owned();
        assert_eq!(home(&core), home(&soname));
        assert_eq!(
            std::fs::read_link(dir.join(STD_LINKER_NAME)).unwrap(),
            Path::new(dist_check::STD_SONAME)
        );

        // A std library that carries a core symbol is refused, and nothing is linked.
        let bad = profile_dir("stage-std-bad");
        cc(
            &bad,
            "std.c",
            "void gnoblin_get_api(void) {}\n",
            &[
                "-shared",
                "-fPIC",
                "-Wl,-soname,libgnoblin-std.so.1",
                "-o",
                &deps_target(STD_BUILT_NAME),
            ],
        );
        let refused = stage_std_dir(&bad).unwrap_err();
        assert!(refused.contains("gnoblin_get_api"), "{refused}");
        assert!(!bad.join(dist_check::STD_SONAME).exists());
    }

    #[test]
    fn a_built_sdk_is_staged_in_its_home_and_one_that_links_a_gnoblin_library_is_refused() {
        let dir = profile_dir("stage-sdks");
        let repo = scratch("stage-sdks-repo");
        assert!(
            stage_sdks(&dir, &repo).unwrap().is_empty(),
            "a tree with no SDK built stages none"
        );

        let module_source = "int gnoblin_test_module(void) { return 0; }\n";
        cc(
            &dir.join(DEPS_DIR),
            "module.c",
            module_source,
            &["-shared", "-fPIC", "-o", PYTHON_BUILT_NAME],
        );
        std::fs::create_dir_all(dir.join(PYTHON_STUBS_DIR)).unwrap();
        assert!(
            stage_sdks(&dir, &repo).unwrap_err().contains("no stubs"),
            "a module needs its stubs"
        );
        for stub in ["std.pyi", "services.pyi"] {
            std::fs::write(dir.join(PYTHON_STUBS_DIR).join(stub), "class A: ...\n").unwrap();
        }
        std::fs::write(
            dir.join(PYTHON_STUBS_DIR).join("__init__.pyi"),
            format!("class A: ...\n{PYTHON_UNDESCRIBED}\n"),
        )
        .unwrap();
        let addon = dir.join(NODE_BUILT_DIR);
        std::fs::create_dir_all(&addon).unwrap();
        let addon_source = "int gnoblin_test_addon(void) { return 0; }\n";
        cc(
            &addon,
            "addon.c",
            addon_source,
            &["-shared", "-fPIC", "-o", "gnoblin.linux-x64-gnu.node"],
        );
        std::fs::write(addon.join("index.js"), "module.exports = {};\n").unwrap();
        std::fs::write(addon.join("index.d.ts"), "export {};\n").unwrap();
        std::fs::create_dir_all(repo.join("crates/gnoblin-node")).unwrap();
        std::fs::write(repo.join(NODE_PACKAGE_JSON), "{\"name\": \"gnoblin\"}\n").unwrap();
        std::fs::write(repo.join(NODE_REGISTER), "export {};\n").unwrap();

        // A file of an earlier stage that this build no longer has is gone after the next.
        std::fs::create_dir_all(dir.join("sdk/python")).unwrap();
        std::fs::write(dir.join("sdk/python/stale.py"), "").unwrap();
        assert_eq!(stage_sdks(&dir, &repo).unwrap().len(), 2);
        for file in [
            "sdk/python/gnoblin.abi3.so",
            "sdk/python/gnoblin-stubs/__init__.pyi",
            "sdk/python/gnoblin-stubs/std.pyi",
            "sdk/python/gnoblin-stubs/services.pyi",
            "sdk/node/gnoblin/package.json",
            "sdk/node/gnoblin/index.js",
            "sdk/node/gnoblin/index.d.ts",
            "sdk/node/gnoblin/gnoblin.linux-x64-gnu.node",
            "sdk/node/gnoblin/register.mjs",
        ] {
            assert!(dir.join(file).is_file(), "{file} is staged");
        }
        assert!(!dir.join("sdk/python/stale.py").exists());

        // A module built without the bridge records the core's SONAME, and is refused. `--no-as-needed`: the module uses nothing of
        // the core, and a linker that drops unused libraries by default would leave the NEEDED entry out.
        let core = good_core(&dir).to_string_lossy().into_owned();
        cc(
            &dir.join(DEPS_DIR),
            "module.c",
            module_source,
            &["-shared", "-fPIC", "-o", PYTHON_BUILT_NAME, "-Wl,--no-as-needed", &core],
        );
        let refused = stage_sdks(&dir, &repo).unwrap_err();
        assert!(refused.contains("needs libgnoblin-core.so.1"), "{refused}");
    }
}
